//! The Responses API. Every request carries the whole conversation, and
//! nothing is stored on the server, as the protocol asks of a provider. The
//! reasoning a model wrote goes back to it as it came, encrypted.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use reqwest::Response;
use rumbo_http::{self as http, Events};
use rumbo_serve::wire::{self, Block, Complete, Completed, Image, Message, Role, Stop, Usage};
use rumbo_serve::{Caller, Failure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const PATH: &str = "/responses";

/// Asks the server for the reasoning of a model in a form it takes back.
const ENCRYPTED: &str = "reasoning.encrypted_content";

/// The type of the opaque data that holds reasoning. It is not one another
/// provider keeps, so they skip it.
const KEPT: &str = "openai.reasoning";

/// A server that speaks this API.
#[async_trait]
pub trait Speaker: Sync {
    /// Whether a request can limit the length of the answer.
    const TAKES_LIMITS: bool = true;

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
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<Reasoning<'a>>,
    store: bool,
    /// Sends every request of a conversation to the servers that hold the
    /// start of it. Without it the server picks one by the first tokens
    /// alone, and can miss the cache the request before filled.
    #[serde(skip_serializing_if = "String::is_empty")]
    prompt_cache_key: String,
    #[serde(skip_serializing_if = "<[&str]>::is_empty")]
    include: &'static [&'static str],
    stream: bool,
}

#[derive(Serialize)]
struct Reasoning<'a> {
    effort: &'a str,
}

#[derive(Serialize)]
struct Tool<'a> {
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
        role: Role,
        content: Content<'a>,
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
    /// Reasoning, as the server gave it.
    #[serde(untagged)]
    Kept(&'a Value),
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
        effort: Option<&str>,
        caller: &Caller,
    ) -> Result<Completed, Failure> {
        let mut request = request(params, effort);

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

fn request<'a>(params: &'a Complete, effort: Option<&'a str>) -> Request<'a> {
    let tools = params.tools.iter().map(|tool| Tool {
        kind: "function",
        name: &tool.name,
        description: &tool.description,
        parameters: &tool.schema,
        strict: false,
    });

    let input = params
        .messages
        .iter()
        .flat_map(|message| items(message, &params.model));

    Request {
        model: &params.model,
        instructions: &params.system,
        input: input.collect(),
        tools: tools.collect(),
        max_output_tokens: params.max_tokens,
        reasoning: effort.map(|effort| Reasoning { effort }),
        store: false,
        prompt_cache_key: cache_key(params),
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

    let item = |(index, block): (usize, &'a Block)| match block {
        // The images a person gave come before their words.
        Block::Text { text, images } => {
            let mut parts: Vec<Part> = images.iter().map(Part::from).collect();

            if !text.is_empty() {
                parts.push(Part::InputText { text });
            }

            Some(Item::Message {
                role: message.role,
                content: if images.is_empty() {
                    Content::Text(text)
                } else {
                    Content::Parts(parts)
                },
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

        Block::Opaque { data } => kept(data, model, &blocks[index + 1..]).map(Item::Kept),
    };

    blocks.iter().enumerate().filter_map(item).collect()
}

/// The reasoning in an opaque block, when it can go back: it is of `model`,
/// the only one that can read it, and what it led to is in `later`, the
/// blocks after it, as the server asks.
fn kept<'a>(data: &'a Value, model: &str, later: &[Block]) -> Option<&'a Value> {
    let has = |name: &str, value: &str| data.get(name).and_then(Value::as_str) == Some(value);

    let led = later
        .iter()
        .any(|block| matches!(block, Block::Text { .. } | Block::ToolCall { .. }));

    if !has("type", KEPT) || !has("model", model) || !led {
        return None;
    }

    data.get("item")
}

/// An event of an answer. Each has only the fields of its type.
#[derive(Deserialize)]
struct Event {
    #[serde(rename = "type", default)]
    kind: String,
    delta: Option<Value>,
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

#[derive(Deserialize)]
struct Cached {
    #[serde(default)]
    cached_tokens: u64,
}

/// Reads an answer to the event that ends it, saying its text as it comes.
async fn read<S: Speaker>(
    server: &S,
    mut events: Events,
    caller: &Caller,
) -> Result<Ended, Failure> {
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

            ("response.completed" | "response.incomplete", Some(ended)) => return Ok(ended),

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

    let text = |of: &Value, name: &str| {
        of.get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };

    for item in ended.output {
        match text(&item, "type").as_str() {
            "reasoning" => content.push(Block::Opaque {
                data: json!({"type": KEPT, "model": model, "item": item}),
            }),

            "message" => {
                let parts = item.get("content").and_then(Value::as_array);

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

    let cached = tokens
        .input_tokens_details
        .map(|details| details.cached_tokens)
        .unwrap_or_default();

    Completed {
        message: Message {
            role: Role::Assistant,
            content,
        },
        stop,
        usage: Usage {
            input: tokens.input_tokens.saturating_sub(cached),
            output: tokens.output_tokens,
            cache_read: cached,
            cache_write: 0,
        },
        context_window: None,
    }
}
