use rumbo_serve::wire::{Block, Completed, Message, Role, Stop, Usage};
use rumbo_serve::{Caller, Failure};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::request::FALLBACK;

/// An answer, put together from the events it comes in.
#[derive(Default)]
pub struct Answer {
    parts: Vec<Part>,
    stop: Stop,
    usage: Usage,
    whole: bool,
}

/// A block of an answer.
enum Part {
    Text(String),
    Call {
        id: String,
        name: String,
        /// The arguments, as far as the model wrote them.
        written: String,
    },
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
}

impl Answer {
    /// Whether the API said that it ended.
    pub fn is_whole(&self) -> bool {
        self.whole
    }

    /// Adds what an event says, and says its text to who waits for it.
    pub fn take(&mut self, data: &str, caller: &Caller) -> Result<(), Failure> {
        let event = serde_json::from_str(data)
            .map_err(|error| Failure::new(format!("an event of the answer: {error}")))?;

        match event {
            Event::MessageStart { message } => self.count(&message.usage),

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
                if let Delta::TextDelta { text } = &delta {
                    caller.say(text);
                }

                if let Some(part) = self.parts.get_mut(index) {
                    part.add(delta);
                }
            }

            Event::MessageDelta { delta, usage } => {
                self.count(&usage);
                self.stop = stop(delta.stop_reason.as_deref());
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
    }

    pub fn completed(mut self) -> Completed {
        let is_fallback = |part: &Part| matches!(part, Part::Fallback(_));

        // Of what a model wrote before it declined, the one that took over
        // went on from the text alone. The API does not take the rest back.
        if let Some(last) = self.parts.iter().rposition(is_fallback) {
            let mut after = self.parts.split_off(last);

            self.parts
                .retain(|part| matches!(part, Part::Text(_) | Part::Fallback(_)));
            self.parts.append(&mut after);
        }

        Completed {
            message: Message {
                role: Role::Assistant,
                content: self.parts.into_iter().filter_map(Part::block).collect(),
            },
            stop: self.stop,
            usage: self.usage,
            context_window: None,
        }
    }
}

impl Part {
    fn opened(mut block: Map<String, Value>) -> Self {
        let mut text = |name: &str| match block.get_mut(name).map(Value::take) {
            Some(Value::String(text)) => text,
            _ => String::new(),
        };

        match text("type").as_str() {
            "text" => Self::Text(text("text")),

            "tool_use" => Self::Call {
                id: text("id"),
                name: text("name"),
                written: String::new(),
            },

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
            (Self::Text(text), Delta::TextDelta { text: more }) => text.push_str(&more),

            (Self::Call { written, .. }, Delta::InputJsonDelta { partial_json }) => {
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

    fn block(self) -> Option<Block> {
        match self {
            Self::Text(text) => Some(Block::text(text)),
            Self::Call { id, name, written } => Some(Block::call(id, name, &written)),
            Self::Reasoning(block) | Self::Fallback(block) => {
                Some(Block::Opaque { data: block.into() })
            }
            Self::Other => None,
        }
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
        // limit on its length does.
        Some("max_tokens" | "model_context_window_exceeded") => Stop::MaxTokens,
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
