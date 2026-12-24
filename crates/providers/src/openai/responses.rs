//! The Responses API. Every request carries the whole conversation, and
//! nothing is stored on the server, as the protocol asks of a provider. The
//! reasoning a model wrote goes back to it as it came, encrypted.

use std::collections::{BTreeMap, HashSet};
use std::mem;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use reqwest::Response;
use rumbo_http::{self as http, Events};
use rumbo_serve::wire::{self, Block, Complete, Completed, Image, Message, Role, Stop, Usage};
use rumbo_serve::{Caller, Failure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::options::{CacheOptions, Options};
use super::search::{self, SEARCH_CALL, SearchTool};

pub const PATH: &str = "/responses";

/// Asks the server for the reasoning of a model in a form it takes back.
const ENCRYPTED: &str = "reasoning.encrypted_content";

/// The type of the opaque data that holds an item to give back as it came:
/// reasoning, or a search of the web. It is not one another provider keeps,
/// so they skip it.
const KEPT: &str = "openai.reasoning";

/// The type of the opaque data that says what the text after it is of the
/// answer: its end, or a comment on the way there. A model that is not told
/// it again takes its comments for answers, and can stop early.
const PHASE: &str = "openai.phase";

/// A server that speaks this API.
#[async_trait]
pub trait Speaker: Sync {
    /// Whether a request can limit the length of the answer.
    const TAKES_LIMITS: bool = true;

    /// Whether the models are OpenAI's own. Those since GPT-6.2 put the
    /// instructions of a request after its input, where the cache does not
    /// reach them, so they go as the first message of the input instead,
    /// which not every other server takes.
    fn is_openai(&self) -> bool;

    /// Sends a request, which is JSON, of the conversation that has this
    /// name for the server's cache.
    async fn ask(&self, body: Vec<u8>, conversation: &str) -> Result<Response, Failure>;

    /// What a failure that came in an answer means, by the code and the
    /// message the server gives it.
    fn failure(&self, code: &str, message: &str) -> Failure {
        super::failure(code, message)
    }
}

/// What is learned of the models of a server while it is used.
#[derive(Default)]
pub struct Responses {
    /// The models that said they have no reasoning to give back, which are
    /// not asked for it again.
    unreasoning: Mutex<HashSet<String>>,
}

#[derive(Serialize)]
struct Request<'a> {
    model: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    instructions: &'a str,
    input: Vec<Item<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<Tool<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Reasoning::is_empty")]
    reasoning: Reasoning<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<Text<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parallel_tool_calls: Option<bool>,
    #[serde(skip_serializing_if = "str::is_empty")]
    service_tier: &'a str,
    store: bool,
    /// Sends every request of a conversation to the servers that hold the
    /// start of it. Without it the server picks one by the first tokens
    /// alone, and can miss the cache the request before filled.
    #[serde(skip_serializing_if = "String::is_empty")]
    prompt_cache_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_options: Option<CacheOptions<'a>>,
    #[serde(skip_serializing_if = "str::is_empty")]
    prompt_cache_retention: &'a str,
    #[serde(skip_serializing_if = "<[&str]>::is_empty")]
    include: &'static [&'static str],
    stream: bool,
}

#[derive(Serialize)]
struct Reasoning<'a> {
    #[serde(skip_serializing_if = "str::is_empty")]
    effort: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    mode: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    context: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    summary: &'a str,
}

impl Reasoning<'_> {
    fn is_empty(&self) -> bool {
        [self.effort, self.mode, self.context, self.summary]
            .iter()
            .all(|chosen| chosen.is_empty())
    }
}

#[derive(Serialize)]
struct Text<'a> {
    verbosity: &'a str,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Tool<'a> {
    Function(Function<'a>),
    Search(SearchTool<'a>),
}

#[derive(Serialize)]
struct Function<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    name: &'a str,
    description: &'a str,
    parameters: &'a Value,
    /// Not strict: the arguments of the tools may be optional, which a
    /// strict schema does not allow.
    strict: bool,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Item<'a> {
    Message {
        role: Speaking,
        content: Content<'a>,
        #[serde(skip_serializing_if = "Option::is_none")]
        phase: Option<&'a str>,
    },
    FunctionCall {
        call_id: &'a str,
        name: &'a str,
        arguments: &'a str,
    },
    FunctionCallOutput {
        call_id: &'a str,
        output: Content<'a>,
    },
    /// Reasoning or a search, as the server gave it.
    #[serde(untagged)]
    Kept(&'a Value),
}

/// Who says a message.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum Speaking {
    Developer,
    User,
    Assistant,
}

impl From<Role> for Speaking {
    fn from(role: Role) -> Self {
        match role {
            Role::User => Self::User,
            Role::Assistant => Self::Assistant,
        }
    }
}

/// A text, or a list of parts when it goes with images.
#[derive(Serialize)]
#[serde(untagged)]
enum Content<'a> {
    Text(&'a str),
    Parts(Vec<Part<'a>>),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Part<'a> {
    InputText { text: &'a str },
    InputImage { image_url: String },
}

impl From<&Image> for Part<'_> {
    fn from(image: &Image) -> Self {
        Self::InputImage {
            image_url: image.data_url(),
        }
    }
}

impl Responses {
    /// Asks for the answer to a conversation.
    pub async fn complete<S: Speaker>(
        &self,
        server: &S,
        params: &Complete,
        options: &Options,
        caller: &Caller,
    ) -> Result<Completed, Failure> {
        let mut request = request(params, options);

        if server.is_openai() && !request.instructions.is_empty() {
            let instructions = Item::Message {
                role: Speaking::Developer,
                content: Content::Text(mem::take(&mut request.instructions)),
                phase: None,
            };

            request.input.insert(0, instructions);
        }

        if !S::TAKES_LIMITS {
            request.max_output_tokens = None;
        }

        if self.unreasoning().contains(&params.model) {
            request.include = &[];
        }

        let mut response = ask(server, &request).await;

        // A model that does not reason refuses a request that asks for its
        // reasoning.
        if let Err(failure) = &response
            && !request.include.is_empty()
            && failure
                .to_string()
                .to_lowercase()
                .contains("encrypted content is not supported")
        {
            self.unreasoning().insert(params.model.clone());

            request.include = &[];
            response = ask(server, &request).await;
        }

        let ended = read(server, Events::new(response?), caller).await?;

        Ok(completed(ended, &params.model))
    }

    fn unreasoning(&self) -> MutexGuard<'_, HashSet<String>> {
        self.unreasoning
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

async fn ask<S: Speaker>(server: &S, request: &Request<'_>) -> Result<Response, Failure> {
    server
        .ask(http::written(request)?, &request.prompt_cache_key)
        .await
}

fn request<'a>(params: &'a Complete, options: &'a Options) -> Request<'a> {
    let tools = params.tools.iter().map(|tool| {
        Tool::Function(Function {
            kind: "function",
            name: &tool.name,
            description: &tool.description,
            parameters: &tool.schema,
            strict: false,
        })
    });

    let input = params
        .messages
        .iter()
        .flat_map(|message| items(message, &params.model));

    Request {
        model: &params.model,
        instructions: &params.system,
        input: input.collect(),
        tools: tools
            .chain(options.search.tool().map(Tool::Search))
            .collect(),
        max_output_tokens: params.max_tokens,
        reasoning: Reasoning {
            effort: &options.effort,
            mode: &options.reasoning_mode,
            context: &options.reasoning_context,
            summary: &options.reasoning_summary,
        },
        text: (!options.verbosity.is_empty()).then_some(Text {
            verbosity: &options.verbosity,
        }),
        temperature: options.temperature,
        top_p: options.top_p,
        parallel_tool_calls: options.parallel(!params.tools.is_empty()),
        service_tier: &options.service_tier,
        store: false,
        prompt_cache_key: cache_key(params),
        prompt_cache_options: options.cache_options(),
        prompt_cache_retention: options.cache_retention(),
        include: &[ENCRYPTED],
        stream: true,
    }
}

/// Names a conversation for the server's cache. The name is made of what
/// starts it, the instructions, the tools, and the first message, which
/// every later request of it repeats: the host only adds to a conversation.
/// A compaction starts it over, and with it the name, as it does what the
/// cache holds.
fn cache_key(params: &Complete) -> String {
    #[derive(Serialize)]
    struct Start<'a> {
        system: &'a str,
        tools: &'a [wire::Tool],
        first: &'a Message,
    }

    let Some(first) = params.messages.first() else {
        return String::new();
    };

    let start = Start {
        system: &params.system,
        tools: &params.tools,
        first,
    };

    let hash = Sha256::digest(serde_json::to_vec(&start).unwrap_or_default());

    hash[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The items a message is for this API, in the order of its blocks.
fn items<'a>(message: &'a Message, model: &str) -> Vec<Item<'a>> {
    let blocks = &message.content;
    let mut phase = None;

    let item = |(index, block): (usize, &'a Block)| match block {
        // The images a person gave come before their words.
        Block::Text { text, images } => {
            let mut parts: Vec<Part> = images.iter().map(Part::from).collect();

            if !text.is_empty() {
                parts.push(Part::InputText { text });
            }

            Some(Item::Message {
                role: message.role.into(),
                content: if images.is_empty() {
                    Content::Text(text)
                } else {
                    Content::Parts(parts)
                },
                phase,
            })
        }

        Block::ToolCall { id, name, args } => Some(Item::FunctionCall {
            call_id: id,
            name,
            arguments: args.get(),
        }),

        Block::ToolResult {
            id, text, images, ..
        } => Some(Item::FunctionCallOutput {
            call_id: id,
            output: if images.is_empty() {
                Content::Text(text)
            } else {
                let text = Part::InputText { text };

                Content::Parts(
                    [text]
                        .into_iter()
                        .chain(images.iter().map(Part::from))
                        .collect(),
                )
            },
        }),

        Block::Opaque { data } if is_of(data, PHASE, model) => {
            phase = data.get("phase").and_then(Value::as_str);

            None
        }

        Block::Opaque { data } => kept(data, model, &blocks[index + 1..]).map(Item::Kept),
    };

    blocks.iter().enumerate().filter_map(item).collect()
}

/// The reasoning or the search in an opaque block, when it can go back: it
/// is of `model`, the only one that can read it, and what it led to is in
/// `later`, the blocks after it, as the server asks.
fn kept<'a>(data: &'a Value, model: &str, later: &[Block]) -> Option<&'a Value> {
    let led = later
        .iter()
        .any(|block| matches!(block, Block::Text { .. } | Block::ToolCall { .. }));

    if !is_of(data, KEPT, model) || !led {
        return None;
    }

    data.get("item")
}

/// Whether opaque data is of the type `kind`, and `model` left it.
fn is_of(data: &Value, kind: &str, model: &str) -> bool {
    let has = |name: &str, value: &str| data.get(name).and_then(Value::as_str) == Some(value);

    has("type", kind) && has("model", model)
}

/// An event of an answer. Each has only the fields of its type.
#[derive(Deserialize)]
struct Event {
    #[serde(rename = "type", default)]
    kind: String,
    delta: Option<Value>,
    /// An item that is whole, and its place in the answer.
    item: Option<Value>,
    #[serde(default)]
    output_index: u64,
    response: Option<Ended>,
    code: Option<String>,
    message: Option<String>,
}

/// The answer, whole, as the event that ends it has it.
#[derive(Deserialize)]
struct Ended {
    #[serde(default)]
    output: Vec<Value>,
    incomplete_details: Option<Incomplete>,
    error: Option<Said>,
    usage: Option<Tokens>,
}

#[derive(Deserialize)]
struct Incomplete {
    #[serde(default)]
    reason: String,
}

#[derive(Deserialize)]
struct Said {
    code: Option<String>,
    message: Option<String>,
}

#[derive(Default, Deserialize)]
struct Tokens {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    input_tokens_details: Option<Cached>,
}

#[derive(Default, Deserialize)]
struct Cached {
    #[serde(default)]
    cached_tokens: u64,
    #[serde(default)]
    cache_write_tokens: u64,
}

/// Reads an answer to the event that ends it, saying its text as it comes,
/// and what the model thinks and looks for.
async fn read<S: Speaker>(
    server: &S,
    mut events: Events,
    caller: &Caller,
) -> Result<Ended, Failure> {
    let mut items = BTreeMap::new();

    loop {
        let data = events.next().await?.ok_or_else(|| {
            Failure::transient("the connection was closed before the answer ended")
        })?;

        let event: Event = serde_json::from_str(&data)
            .map_err(|error| Failure::new(format!("an event of the answer: {error}")))?;

        match (event.kind.as_str(), event.response) {
            ("response.output_text.delta" | "response.refusal.delta", _) => {
                if let Some(Value::String(text)) = event.delta {
                    caller.say(&text);
                }
            }

            ("response.reasoning_summary_text.delta", _) => {
                if let Some(Value::String(text)) = event.delta {
                    caller.think(&text);
                }
            }

            ("response.reasoning_summary_text.done", _) => caller.think("\n"),

            ("response.output_item.done", _) => {
                if let Some(item) = event.item {
                    if let Some(told) = search::told(&item) {
                        caller.think(&told);
                    }

                    items.insert(event.output_index, item);
                }
            }

            // When the model can search, ChatGPT ends an answer without
            // repeating what it holds.
            ("response.completed" | "response.incomplete", Some(mut ended)) => {
                if ended.output.is_empty() {
                    ended.output = items.into_values().collect();
                }

                return Ok(ended);
            }

            ("response.failed", ended) => {
                let said = ended.and_then(|ended| ended.error);

                return Err(match said {
                    Some(said) => server.failure(
                        &said.code.unwrap_or_default(),
                        &said.message.unwrap_or_default(),
                    ),
                    None => Failure::new("the answer failed, and the server does not say why"),
                });
            }

            ("error", _) => {
                return Err(server.failure(
                    &event.code.unwrap_or_default(),
                    &event.message.unwrap_or_default(),
                ));
            }

            _ => {}
        }
    }
}

/// What the answer holds, for the host.
fn completed(ended: Ended, model: &str) -> Completed {
    let mut content = Vec::new();
    let mut called = false;
    let mut refused = false;
    let mut searches = 0;

    let text = |of: &Value, name: &str| {
        of.get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };

    for item in ended.output {
        match text(&item, "type").as_str() {
            kind @ ("reasoning" | SEARCH_CALL) => {
                if kind == SEARCH_CALL {
                    searches += 1;
                }

                content.push(Block::Opaque {
                    data: json!({"type": KEPT, "model": model, "item": item}),
                });
            }

            "message" => {
                let parts = item.get("content").and_then(Value::as_array);
                let phase = text(&item, "phase");

                if !phase.is_empty() {
                    content.push(Block::Opaque {
                        data: json!({"type": PHASE, "model": model, "phase": phase}),
                    });
                }

                for part in parts.into_iter().flatten() {
                    let refusal = text(part, "type") == "refusal";
                    let said = text(part, if refusal { "refusal" } else { "text" });

                    refused |= refusal;

                    if !said.is_empty() {
                        content.push(Block::text(said));
                    }
                }
            }

            "function_call" => {
                called = true;

                content.push(Block::call(
                    text(&item, "call_id"),
                    text(&item, "name"),
                    &text(&item, "arguments"),
                ));
            }

            _ => {}
        }
    }

    let incomplete = ended
        .incomplete_details
        .map(|details| details.reason)
        .unwrap_or_default();

    let stop = match incomplete.as_str() {
        "max_output_tokens" => Stop::MaxTokens,
        "content_filter" => Stop::Refusal,
        _ if refused => Stop::Refusal,
        _ if called => Stop::ToolCalls,
        _ => Stop::End,
    };

    let tokens = ended.usage.unwrap_or_default();

    let Cached {
        cached_tokens: read,
        cache_write_tokens: written,
    } = tokens.input_tokens_details.unwrap_or_default();

    Completed {
        message: Message {
            role: Role::Assistant,
            content,
        },
        stop,
        usage: Usage {
            input: tokens.input_tokens.saturating_sub(read + written),
            output: tokens.output_tokens,
            cache_read: read,
            cache_write: written,
            // The model reads the conversation again after each search, and
            // every time counts, but what it found is not kept: what the
            // conversation takes is about what one of those times did.
            context: (searches > 0)
                .then(|| tokens.input_tokens / (searches + 1) + tokens.output_tokens),
        },
        context_window: None,
    }
}
