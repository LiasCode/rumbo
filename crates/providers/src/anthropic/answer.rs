use rumbo_serve::wire::{Block, Completed, Message, Role, Stop, Usage};
use rumbo_serve::{Caller, Failure};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use url::Url;

use super::request::{CITED, FALLBACK, FETCHED, SEARCHED, SERVED, WEB_FETCH, WEB_SEARCH};
use crate::web;

/// Why an answer ends when the API stops to rest in the middle of it, as it
/// does after running many tools.
const PAUSE: &str = "pause_turn";

/// An answer, put together from the events it comes in.
#[derive(Default)]
pub struct Answer {
    parts: Vec<Part>,
    stop: Stop,
    usage: Usage,
    /// How many tokens the model read the first time. It reads the
    /// conversation again after each round of tools the API runs, and the
    /// usage is the sum.
    first_read: u64,
    /// What the conversation took the last time the model read it, when the
    /// API says it of each time.
    last_reading: Option<u64>,
    whole: bool,
    paused: bool,
}

/// A block of an answer.
enum Part {
    Text {
        text: String,
        /// Where it is from, as the API says it.
        citations: Vec<Value>,
    },
    Call {
        id: String,
        name: String,
        /// The arguments, as far as the model wrote them.
        written: String,
    },
    /// The call of a tool the API runs.
    Served {
        block: Map<String, Value>,
        written: String,
    },
    /// What a tool the API ran found, which the API wants back.
    Found(Map<String, Value>),
    /// Reasoning, which the API wants back as it gave it.
    Reasoning(Map<String, Value>),
    /// The mark of where another model took over, after the one before it
    /// declined. The API wants it back too.
    Fallback(Map<String, Value>),
    /// One of a kind that nothing sent asks for.
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Event {
    MessageStart {
        message: Opened,
    },
    ContentBlockStart {
        index: usize,
        content_block: Map<String, Value>,
    },
    ContentBlockDelta {
        index: usize,
        delta: Delta,
    },
    ContentBlockStop {
        index: usize,
    },
    MessageDelta {
        delta: Ended,
        #[serde(default)]
        usage: Tokens,
    },
    MessageStop,
    Error {
        error: Said,
    },
    /// One that says nothing of the answer, such as `ping`, or that came
    /// after this was written.
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Opened {
    #[serde(default)]
    usage: Tokens,
}

#[derive(Deserialize)]
struct Ended {
    stop_reason: Option<String>,
}

#[derive(Deserialize)]
struct Said {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[expect(clippy::enum_variant_names, reason = "they are the names of the API")]
enum Delta {
    TextDelta {
        text: String,
    },
    InputJsonDelta {
        partial_json: String,
    },
    ThinkingDelta {
        thinking: String,
    },
    SignatureDelta {
        signature: String,
    },
    CitationsDelta {
        citation: Value,
    },
    #[serde(other)]
    Other,
}

/// The tokens counted so far. Each count is of the whole message, so the
/// last that is said stands.
#[derive(Default, Deserialize)]
struct Tokens {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    /// Those of each time the model read the conversation, which is once
    /// more after each tool the API runs.
    iterations: Option<Vec<Iteration>>,
}

#[derive(Deserialize)]
struct Iteration {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: u64,
}

impl Iteration {
    /// What the conversation took by its end.
    fn context(&self) -> u64 {
        self.input_tokens
            + self.output_tokens
            + self.cache_read_input_tokens
            + self.cache_creation_input_tokens
    }
}

impl Answer {
    /// Whether the API said that it ended.
    pub fn is_whole(&self) -> bool {
        self.whole
    }

    /// Whether the API stopped to rest, and goes on once it has back what
    /// it said.
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Adds what an event says, and says to who waits for it its text and
    /// what the model thinks and does.
    pub fn take(&mut self, data: &str, caller: &Caller) -> Result<(), Failure> {
        let event = serde_json::from_str(data)
            .map_err(|error| Failure::new(format!("an event of the answer: {error}")))?;

        match event {
            Event::MessageStart { message } => {
                self.count(&message.usage);
                self.first_read = self.read();
            }

            Event::ContentBlockStart {
                index,
                content_block,
            } => {
                // They start in order, so one that skips some was not read
                // right, and the answer would not be what the model wrote.
                if index != self.parts.len() {
                    return Err(Failure::new(format!(
                        "block {index} of the answer came after {}",
                        self.parts.len()
                    )));
                }

                self.parts.push(Part::opened(content_block));
            }

            Event::ContentBlockDelta { index, delta } => {
                match &delta {
                    Delta::TextDelta { text } => caller.say(text),
                    Delta::ThinkingDelta { thinking } if !thinking.is_empty() => {
                        caller.think(thinking);
                    }
                    _ => {}
                }

                if let Some(part) = self.parts.get_mut(index) {
                    part.add(delta);
                }
            }

            Event::ContentBlockStop { index } => {
                if let Some(part) = self.parts.get_mut(index) {
                    part.close(caller);
                }
            }

            Event::MessageDelta { delta, usage } => {
                self.count(&usage);
                self.stop = stop(delta.stop_reason.as_deref());
                self.paused = delta.stop_reason.as_deref() == Some(PAUSE);
            }

            Event::MessageStop => self.whole = true,

            Event::Error { error } => return Err(failure(&error)),
            Event::Other => {}
        }

        Ok(())
    }

    fn count(&mut self, tokens: &Tokens) {
        let counts = [
            (&mut self.usage.input, tokens.input_tokens),
            (&mut self.usage.output, tokens.output_tokens),
            (&mut self.usage.cache_read, tokens.cache_read_input_tokens),
            (
                &mut self.usage.cache_write,
                tokens.cache_creation_input_tokens,
            ),
        ];

        for (count, said) in counts {
            *count = said.unwrap_or(*count);
        }

        let last_reading = tokens
            .iterations
            .iter()
            .flatten()
            .rfind(|iteration| ["message", "fallback_message"].contains(&&*iteration.kind))
            .map(Iteration::context);

        self.last_reading = last_reading.or(self.last_reading);
    }

    pub fn completed(mut self) -> Completed {
        self.usage.context = self.context();

        let is_fallback = |part: &Part| matches!(part, Part::Fallback(_));

        // Of what a model wrote before it declined, the one that took over
        // went on from the text alone. The API does not take the rest back,
        // but for the tools it ran.
        if let Some(last) = self.parts.iter().rposition(is_fallback) {
            let mut after = self.parts.split_off(last);

            let found: Vec<Value> = self
                .parts
                .iter()
                .filter_map(|part| match part {
                    Part::Found(block) => block.get("tool_use_id").cloned(),
                    _ => None,
                })
                .collect();

            self.parts.retain(|part| match part {
                Part::Text { .. } | Part::Fallback(_) | Part::Found(_) => true,
                Part::Served { block, .. } => {
                    block.get("id").is_some_and(|call| found.contains(call))
                }
                _ => false,
            });

            self.parts.append(&mut after);
        }

        let is_text = |part: &Part| matches!(part, Part::Text { .. });

        Completed {
            message: Message {
                role: Role::Assistant,
                content: self
                    .parts
                    .chunk_by(|one, next| is_text(one) && is_text(next))
                    .flat_map(blocks)
                    .collect(),
            },
            stop: self.stop,
            usage: self.usage,
            context_window: None,
        }
    }

    /// How many tokens of the conversation the model read, all the times.
    fn read(&self) -> u64 {
        self.usage.input + self.usage.cache_read + self.usage.cache_write
    }

    /// What the conversation takes, when the API ran tools. What they found
    /// stays in it, so it is what the model read the last time. When the API
    /// does not say that, it is the rest of what was read, if it was read
    /// twice, and with more times it is taken to have grown evenly.
    fn context(&self) -> Option<u64> {
        let is_found = |part: &Part| matches!(part, Part::Found(_));

        let ran = |part: &Part| matches!(part, Part::Served { .. } | Part::Found(_));

        if !self.parts.iter().any(ran) {
            return None;
        }

        // Results that start an answer are of calls the one before left, and
        // were there the first time.
        let rounds = self
            .parts
            .iter()
            .skip_while(|part| is_found(part))
            .collect::<Vec<_>>()
            .windows(2)
            .filter(|pair| is_found(pair[0]) && !is_found(pair[1]))
            .count() as u64;

        let read = match rounds {
            0 => self.read(),
            _ => (2 * self.read() / (rounds + 1))
                .saturating_sub(self.first_read)
                .max(self.first_read),
        };

        self.last_reading.or(Some(read + self.usage.output))
    }
}

impl Part {
    fn opened(mut block: Map<String, Value>) -> Self {
        let mut text = |name: &str| match block.get_mut(name).map(Value::take) {
            Some(Value::String(text)) => text,
            _ => String::new(),
        };

        match text("type").as_str() {
            "text" => Self::Text {
                text: text("text"),
                citations: Vec::new(),
            },

            "tool_use" => Self::Call {
                id: text("id"),
                name: text("name"),
                written: String::new(),
            },

            SERVED => {
                block.insert("type".to_string(), SERVED.into());
                block.entry("input").or_insert_with(|| json!({}));

                Self::Served {
                    block,
                    written: String::new(),
                }
            }

            kind @ (SEARCHED | FETCHED) => {
                block.insert("type".to_string(), kind.into());

                Self::Found(block)
            }

            kind @ ("thinking" | "redacted_thinking") => {
                block.insert("type".to_string(), kind.into());

                Self::Reasoning(block)
            }

            FALLBACK => {
                block.insert("type".to_string(), FALLBACK.into());

                Self::Fallback(block)
            }

            _ => Self::Other,
        }
    }

    fn add(&mut self, delta: Delta) {
        match (self, delta) {
            (Self::Text { text, .. }, Delta::TextDelta { text: more }) => text.push_str(&more),

            (Self::Text { citations, .. }, Delta::CitationsDelta { citation }) => {
                citations.push(citation);
            }

            (
                Self::Call { written, .. } | Self::Served { written, .. },
                Delta::InputJsonDelta { partial_json },
            ) => {
                written.push_str(&partial_json);
            }

            (Self::Reasoning(block), Delta::ThinkingDelta { thinking }) => {
                append(block, "thinking", &thinking);
            }

            (Self::Reasoning(block), Delta::SignatureDelta { signature }) => {
                append(block, "signature", &signature);
            }

            _ => {}
        }
    }

    /// Does what is left when no more comes of it, and says what is only
    /// known then.
    fn close(&mut self, caller: &Caller) {
        match self {
            Self::Text { citations, .. } => {
                let sources = sources(citations);

                if !sources.is_empty() {
                    caller.say(&sources);
                }
            }

            Self::Reasoning(block) => {
                let thought = block.get("thinking").and_then(Value::as_str);

                if thought.is_some_and(|thought| !thought.is_empty() && !thought.ends_with('\n')) {
                    caller.think("\n");
                }
            }

            Self::Served { block, written } => {
                if let Ok(input @ Value::Object(_)) = serde_json::from_str(written) {
                    block.insert("input".to_string(), input);
                }

                if let Some(told) = told(block) {
                    caller.think(&told);
                }
            }

            _ => {}
        }
    }

    fn block(&self) -> Option<Block> {
        match self {
            Self::Text { text, .. } => Some(Block::text(text)),
            Self::Call { id, name, written } => Some(Block::call(id, name, written)),
            Self::Served { block, .. }
            | Self::Found(block)
            | Self::Reasoning(block)
            | Self::Fallback(block) => Some(Block::Opaque {
                data: block.clone().into(),
            }),
            Self::Other => None,
        }
    }
}

/// The blocks that hold a part, or the texts that follow one another. The
/// API cuts a text where what it cites changes, so those that cite are one
/// text for the person, with its sources, after what the API wants back.
fn blocks(parts: &[Part]) -> Vec<Block> {
    let texts = || {
        parts.iter().filter_map(|part| match part {
            Part::Text { text, citations } if !text.is_empty() => Some((text, citations)),
            _ => None,
        })
    };

    if texts().all(|(_, citations)| citations.is_empty()) {
        return parts.iter().filter_map(Part::block).collect();
    }

    let given = texts().map(|(text, citations)| {
        let mut block = json!({"type": "text", "text": text});

        if !citations.is_empty() {
            block["citations"] = json!(citations);
        }

        block
    });

    let read = texts().map(|(text, citations)| format!("{text}{}", sources(citations)));

    vec![
        Block::Opaque {
            data: json!({"type": CITED, "blocks": given.collect::<Vec<_>>()}),
        },
        Block::text(read.collect::<String>()),
    ]
}

/// The pages a text is from, as links after it.
fn sources(citations: &[Value]) -> String {
    let mut links: Vec<String> = Vec::new();

    for address in citations.iter().filter_map(|cited| cited["url"].as_str()) {
        let page = Url::parse(address).ok();

        let site = page
            .as_ref()
            .and_then(Url::host_str)
            .map_or(address, |host| host.trim_start_matches("www."));

        let link = format!("[{site}]({address})");

        if !links.contains(&link) {
            links.push(link);
        }
    }

    if links.is_empty() {
        return String::new();
    }

    format!(" ({})", links.join(", "))
}

/// What the model does on the web, by its call of a tool the API runs, for
/// a person to read.
fn told(call: &Map<String, Value>) -> Option<String> {
    let input = |name: &str| call.get("input")?.get(name)?.as_str();

    match call.get("name")?.as_str()? {
        WEB_SEARCH => input("query").map(web::searched),
        WEB_FETCH => input("url").map(web::opened),
        _ => None,
    }
}

/// An answer that went on after a pause, whole again.
pub fn joined(before: Completed, after: Completed) -> Completed {
    let (first, then) = (before.usage, after.usage);

    let last = then.input + then.output + then.cache_read + then.cache_write;

    Completed {
        message: Message {
            role: Role::Assistant,
            content: [before.message.content, after.message.content].concat(),
        },
        stop: after.stop,
        usage: Usage {
            input: first.input + then.input,
            output: first.output + then.output,
            cache_read: first.cache_read + then.cache_read,
            cache_write: first.cache_write + then.cache_write,
            context: Some(then.context.unwrap_or(last)),
        },
        context_window: None,
    }
}

/// Adds to a text of a block that comes in pieces.
fn append(block: &mut Map<String, Value>, name: &str, more: &str) {
    match block.get_mut(name) {
        Some(Value::String(text)) => text.push_str(more),
        _ => {
            block.insert(name.to_string(), more.into());
        }
    }
}

fn stop(reason: Option<&str>) -> Stop {
    match reason {
        Some("tool_use") => Stop::ToolCalls,
        // The context that fills while the model answers cuts it as the
        // limit on its length does, and so does a pause nobody goes on from.
        Some("max_tokens" | "model_context_window_exceeded" | PAUSE) => Stop::MaxTokens,
        Some("refusal") => Stop::Refusal,
        _ => Stop::End,
    }
}

/// A failure that came once the answer had started. It has no status, only
/// the name of its kind.
fn failure(said: &Said) -> Failure {
    let message = format!("{}: {}", said.kind, said.message);

    match said.kind.as_str() {
        "api_error" | "overloaded_error" | "rate_limit_error" | "timeout_error" => {
            Failure::transient(message)
        }
        _ => Failure::new(message),
    }
}
