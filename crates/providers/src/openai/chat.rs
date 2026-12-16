//! The Chat Completions API.

use rumbo_http::{self as http, Events};
use rumbo_serve::wire::{self, Block, Complete, Completed, Message, Role, Stop, Usage};
use rumbo_serve::{Caller, Failure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::failure;
use crate::server::Server;

const PATH: &str = "/chat/completions";

#[derive(Serialize)]
struct Request<'a> {
    model: &'a str,
    messages: Vec<Sent<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<Tool<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_completion_tokens: Option<u32>,
    /// Left out when none is chosen, so a server that does not know it is
    /// not sent it.
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'a str>,
    stream: bool,
    stream_options: StreamOptions,
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Serialize)]
struct Sent<'a> {
    role: &'static str,
    content: Content<'a>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<Call<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<&'a str>,
}

impl<'a> Sent<'a> {
    fn new(role: &'static str, content: Content<'a>) -> Self {
        Self {
            role,
            content,
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }
}

/// A text, or a list of parts when the message shows images.
#[derive(Serialize)]
#[serde(untagged)]
enum Content<'a> {
    One(&'a str),
    Text(String),
    Parts(Vec<Part>),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Part {
    Text { text: String },
    ImageUrl { image_url: Address },
}

#[derive(Serialize)]
struct Address {
    url: String,
}

impl From<&wire::Image> for Part {
    fn from(image: &wire::Image) -> Self {
        Self::ImageUrl {
            image_url: Address {
                url: image.data_url(),
            },
        }
    }
}

#[derive(Serialize)]
struct Call<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    kind: &'static str,
    function: Called<'a>,
}

#[derive(Serialize)]
struct Called<'a> {
    name: &'a str,
    arguments: &'a str,
}

#[derive(Serialize)]
struct Tool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    function: Declared<'a>,
}

#[derive(Serialize)]
struct Declared<'a> {
    name: &'a str,
    description: &'a str,
    parameters: &'a Value,
}

/// Asks for the answer to a conversation.
pub async fn complete(
    server: &Server,
    params: &Complete,
    effort: Option<&str>,
    caller: &Caller,
) -> Result<Completed, Failure> {
    let mut messages = vec![Sent::new("system", Content::One(&params.system))];

    messages.extend(params.messages.iter().flat_map(sent));

    let tools = params.tools.iter().map(|tool| Tool {
        kind: "function",
        function: Declared {
            name: &tool.name,
            description: &tool.description,
            parameters: &tool.schema,
        },
    });

    let request = Request {
        model: &params.model,
        messages,
        tools: tools.collect(),
        max_completion_tokens: params.max_tokens,
        reasoning_effort: effort,
        stream: true,
        stream_options: StreamOptions {
            include_usage: true,
        },
    };

    let mut events = Events::new(server.post(PATH, http::written(&request)?).await?);
    let mut answer = Answer::default();

    while let Some(data) = events.next().await? {
        if data == "[DONE]" {
            break;
        }

        answer.take(&data, caller)?;
    }

    Ok(answer.completed())
}

fn sent(message: &Message) -> Vec<Sent<'_>> {
    match message.role {
        Role::Assistant => vec![assistant(message)],
        Role::User => user(message),
    }
}

fn assistant(message: &Message) -> Sent<'_> {
    let calls = message.content.iter().filter_map(|block| match block {
        Block::ToolCall { id, name, args } => Some(Call {
            id,
            kind: "function",
            function: Called {
                name,
                arguments: args.get(),
            },
        }),
        _ => None,
    });

    Sent {
        tool_calls: calls.collect(),
        ..Sent::new("assistant", Content::Text(texts(message)))
    }
}

/// A message of the user's carries the results of tools and what the person
/// says together. This API wants each result as a message of its own, with
/// text alone, so the images of the results go after them all, in a message
/// that says whose they are, and then goes what the person says.
fn user(message: &Message) -> Vec<Sent<'_>> {
    let mut sent = Vec::new();
    let mut shown = Vec::new();
    let mut given = Vec::new();

    for block in &message.content {
        match block {
            Block::ToolResult {
                id, text, images, ..
            } => {
                sent.push(Sent {
                    tool_call_id: Some(id),
                    ..Sent::new("tool", Content::One(text))
                });

                if !images.is_empty() {
                    shown.push(Part::Text {
                        text: format!("The image(s) of the result of tool call {id}:"),
                    });

                    shown.extend(images.iter().map(Part::from));
                }
            }

            Block::Text { images, .. } => given.extend(images.iter().map(Part::from)),
            Block::ToolCall { .. } | Block::Opaque { .. } => {}
        }
    }

    if !shown.is_empty() {
        sent.push(Sent::new("user", Content::Parts(shown)));
    }

    let text = texts(message);

    // The images a person gave come before their words.
    match (given.is_empty(), text.is_empty()) {
        (true, true) => {}
        (true, false) => sent.push(Sent::new("user", Content::Text(text))),
        (false, true) => sent.push(Sent::new("user", Content::Parts(given))),
        (false, false) => {
            given.push(Part::Text { text });
            sent.push(Sent::new("user", Content::Parts(given)));
        }
    }

    sent
}

/// The texts of a message, as one.
fn texts(message: &Message) -> String {
    let texts: Vec<&str> = message
        .content
        .iter()
        .filter_map(|block| match block {
            Block::Text { text, .. } if !text.is_empty() => Some(text.as_str()),
            _ => None,
        })
        .collect();

    texts.join("\n\n")
}

/// A piece of an answer. Servers leave out what they have nothing to say
/// of, or say it is null.
#[derive(Deserialize)]
struct Chunk {
    choices: Option<Vec<Chosen>>,
    usage: Option<Tokens>,
    error: Option<Said>,
}

#[derive(Deserialize)]
struct Chosen {
    delta: Option<Delta>,
    finish_reason: Option<String>,
}

#[derive(Default, Deserialize)]
struct Delta {
    content: Option<String>,
    refusal: Option<String>,
    tool_calls: Option<Vec<Piece>>,
}

/// A piece of a call: what it has is added to the call at its index.
#[derive(Deserialize)]
struct Piece {
    index: Option<usize>,
    id: Option<String>,
    function: Option<PieceOf>,
}

#[derive(Default, Deserialize)]
struct PieceOf {
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Deserialize)]
struct Tokens {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    prompt_tokens_details: Option<Cached>,
}

#[derive(Deserialize)]
struct Cached {
    cached_tokens: Option<u64>,
}

/// A failure a server says in the answer. The code is a number in some.
#[derive(Deserialize)]
struct Said {
    code: Option<Value>,
    #[serde(default)]
    message: String,
}

/// An answer, put together from the pieces it comes in.
#[derive(Default)]
struct Answer {
    text: String,
    calls: Vec<Asked>,
    stop: Stop,
    usage: Usage,
}

#[derive(Default)]
struct Asked {
    id: String,
    name: String,
    written: String,
}

/// More calls than any answer has: an index beyond is not one.
const MOST_CALLS: usize = 1024;

impl Answer {
    fn take(&mut self, data: &str, caller: &Caller) -> Result<(), Failure> {
        let chunk: Chunk = serde_json::from_str(data)
            .map_err(|error| Failure::new(format!("a piece of the answer: {error}")))?;

        if let Some(said) = chunk.error {
            let code = said.code.as_ref().and_then(Value::as_str);

            return Err(failure(code.unwrap_or_default(), &said.message));
        }

        if let Some(tokens) = chunk.usage {
            let cached = tokens
                .prompt_tokens_details
                .and_then(|details| details.cached_tokens)
                .unwrap_or_default();

            self.usage = Usage {
                input: tokens
                    .prompt_tokens
                    .unwrap_or_default()
                    .saturating_sub(cached),
                output: tokens.completion_tokens.unwrap_or_default(),
                cache_read: cached,
                cache_write: 0,
            };
        }

        for chosen in chunk.choices.unwrap_or_default() {
            let delta = chosen.delta.unwrap_or_default();

            if delta.refusal.is_some() {
                self.stop = Stop::Refusal;
            }

            for text in [delta.content, delta.refusal].into_iter().flatten() {
                if !text.is_empty() {
                    caller.say(&text);
                    self.text.push_str(&text);
                }
            }

            for piece in delta.tool_calls.unwrap_or_default() {
                self.add(piece)?;
            }

            match chosen.finish_reason.as_deref() {
                Some("length") => self.stop = Stop::MaxTokens,
                Some("content_filter") => self.stop = Stop::Refusal,
                _ => {}
            }
        }

        Ok(())
    }

    fn add(&mut self, piece: Piece) -> Result<(), Failure> {
        let index = piece.index.unwrap_or_default();

        if index >= MOST_CALLS {
            return Err(Failure::new(format!(
                "the answer has a tool call at {index}"
            )));
        }

        if self.calls.len() <= index {
            self.calls.resize_with(index + 1, Asked::default);
        }

        let call = &mut self.calls[index];
        let function = piece.function.unwrap_or_default();

        call.id.push_str(&piece.id.unwrap_or_default());
        call.name.push_str(&function.name.unwrap_or_default());
        call.written
            .push_str(&function.arguments.unwrap_or_default());

        Ok(())
    }

    fn completed(self) -> Completed {
        let mut content = Vec::new();

        if !self.text.is_empty() {
            content.push(Block::text(self.text));
        }

        let stop = match self.stop {
            Stop::End if !self.calls.is_empty() => Stop::ToolCalls,
            stop => stop,
        };

        content.extend(
            self.calls
                .into_iter()
                .map(|call| Block::call(call.id, call.name, &call.written)),
        );

        Completed {
            message: Message {
                role: Role::Assistant,
                content,
            },
            stop,
            usage: self.usage,
            context_window: None,
        }
    }
}
