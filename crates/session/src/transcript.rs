//! What the entries of a session add up to. The conversation a model is
//! sent is rebuilt from the entries and from nothing else, so a session
//! reproduces what the model saw at every turn.

use rumbo_core::{Block, Conversation, INTERRUPTED, Message, Role, Said, ToolResult};

use rumbo_provider::Usage;

use crate::entry::{Context, Entry, NoteKind, Record, Section, System};

/// What the harness tells the model where a run that did not finish is
/// continued.
pub const RESUMED: &str = "[harness] The run was interrupted before it finished, and tool calls in progress did not complete. Check the current state of the project and continue working on the objective.";

/// What the entries of a session add up to.
#[derive(Debug, Clone, Default)]
pub struct State {
    /// The system prompt and the tools last recorded.
    pub system: System,
    /// The conversation as a model is sent it.
    pub conversation: Conversation,
    /// What the last run was asked.
    pub objective: Option<Said>,
    /// Whether the last run did not end done, so it can be resumed.
    pub unfinished: bool,
    /// How many tokens the conversation took as of the model's last answer,
    /// as the provider counted them. It is zero right after a compaction.
    pub tokens: u64,
    /// How many tokens the model's context holds, when a provider has said.
    pub window: Option<u64>,
    /// The ambient context in force, in the order it first appeared.
    pub sections: Vec<Section>,
    /// What the last request left in the provider's cache.
    pub cache: Cache,
}

/// What a request left in its provider's cache, as the provider counted it:
/// the tokens it read from the cache and those it wrote there. The next
/// request starts with all of them, so a provider that kept them reads them
/// all. A compaction or a new system prompt changes that start, and leaves
/// nothing to read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cache {
    provider: String,
    model: String,
    tokens: u64,
}

impl Cache {
    /// What a request that `provider` and `model` answered leaves. Nothing
    /// is expected of one for which the model was asked several times: what
    /// it read and wrote adds all of them up.
    pub(crate) fn left(provider: &str, model: &str, usage: Usage) -> Self {
        if usage.context.is_some() {
            return Self::default();
        }

        Self {
            provider: provider.to_string(),
            model: model.to_string(),
            tokens: usage.cache_read + usage.cache_write,
        }
    }

    /// Says how much of what the cache held the next request, which cost
    /// `usage`, did not read, or nothing when it read all of it. Another
    /// provider or model has a cache of its own, which held nothing for it.
    pub fn miss(&self, provider: &str, model: &str, usage: Usage) -> Option<String> {
        if provider != self.provider || model != self.model || usage.cache_read >= self.tokens {
            return None;
        }

        Some(format!(
            "cache miss: the provider read {} of the {} tokens the previous request left in its \
             cache; the other {} counted as new input",
            usage.cache_read,
            self.tokens,
            self.tokens - usage.cache_read
        ))
    }
}

/// Replays entries into what they add up to.
pub fn build(entries: &[Entry]) -> State {
    let mut builder = Builder::default();

    for entry in entries {
        builder.add(&entry.record);
    }

    builder.close_pending();

    State {
        system: builder.system,
        conversation: Conversation::from(builder.messages),
        objective: builder.objective,
        unfinished: builder.unfinished,
        tokens: builder.tokens,
        window: builder.window,
        sections: builder.sections,
        cache: builder.cache,
    }
}

#[derive(Default)]
struct Builder {
    system: System,
    messages: Vec<Message>,
    objective: Option<Said>,
    unfinished: bool,
    tokens: u64,
    window: Option<u64>,
    /// The ids of the tool calls of the last answer without a result yet.
    pending: Vec<String>,
    /// The ambient sections in force, in the order they first appeared, so
    /// telling them all again is always the same text.
    sections: Vec<Section>,
    cache: Cache,
}

impl Builder {
    fn add(&mut self, record: &Record) {
        match record {
            // Opaque blocks are only valid after the exact start that
            // produced them. A new system prompt changes it, so they go.
            Record::System(system) => {
                for message in &mut self.messages {
                    message
                        .content
                        .retain(|block| !matches!(block, Block::Opaque { .. }));
                }

                self.system = system.clone();
                self.cache = Cache::default();
            }

            // The conversation starts over: the ambient context the model
            // still needs, then the summary. Nothing earlier is replayed.
            Record::Compaction(compaction) => {
                self.messages.clear();
                self.pending.clear();
                self.tokens = 0;
                self.cache = Cache::default();

                if !self.sections.is_empty() {
                    self.text(render(&self.sections));
                }

                self.user(Block::Text {
                    text: compaction.text.clone(),
                    images: compaction.images.clone(),
                });
            }

            Record::Context(context) => {
                self.close_pending();
                self.text(render(&context.sections));

                for section in &context.sections {
                    self.set(section);
                }
            }

            Record::Note(note) => {
                if note.kind == NoteKind::Done {
                    self.unfinished = false;
                }
            }

            Record::User(said) => {
                self.objective = Some(said.clone());
                self.unfinished = true;
                self.close_pending();
                self.user(said.clone().into());
            }

            Record::Steer(said) | Record::Harness(said) => {
                self.close_pending();
                self.user(said.clone().into());
            }

            Record::Assistant(assistant) => {
                let message = assistant.message.clone().into_message();
                let usage = assistant.usage;

                self.close_pending();
                self.pending = message.calls().map(|call| call.id.clone()).collect();
                self.messages.push(message);
                self.tokens = usage.context();

                self.cache = Cache::left(&assistant.provider, &assistant.model, usage);

                if assistant.window.is_some() {
                    self.window = assistant.window;
                }
            }

            Record::ToolResult(outcome) => {
                self.pending.retain(|id| *id != outcome.id);

                self.user(Block::ToolResult(ToolResult {
                    id: outcome.id.clone(),
                    text: outcome.text.clone(),
                    is_error: outcome.is_error,
                    images: outcome.images.clone(),
                }));
            }
        }
    }

    fn text(&mut self, text: String) {
        self.user(Block::text(text));
    }

    /// Adds a block to the user's turn, starting one when the last message
    /// is the model's: the turns of a conversation alternate.
    fn user(&mut self, block: Block) {
        match self.messages.last_mut() {
            Some(last) if last.role == Role::User => last.content.push(block),

            _ => self.messages.push(Message {
                role: Role::User,
                content: vec![block],
            }),
        }
    }

    /// Records the text a section has now, or that it is gone.
    fn set(&mut self, section: &Section) {
        let known = self
            .sections
            .iter()
            .position(|known| known.name == section.name);

        match known {
            Some(index) if section.text.is_empty() => {
                self.sections.remove(index);
            }
            Some(index) => self.sections[index].text.clone_from(&section.text),
            None if section.text.is_empty() => {}
            None => self.sections.push(section.clone()),
        }
    }

    /// Gives every call that never got a result one that says so: a model
    /// is not sent a call without its result.
    fn close_pending(&mut self) {
        for id in std::mem::take(&mut self.pending) {
            self.user(Block::ToolResult(ToolResult {
                id,
                text: INTERRUPTED.to_string(),
                is_error: true,
                images: Vec::new(),
            }));
        }
    }
}

/// The text the model reads for ambient sections.
fn render(sections: &[Section]) -> String {
    let rendered: Vec<String> = sections
        .iter()
        .map(|section| {
            if section.text.is_empty() {
                format!("<context name={:?} removed=\"true\"/>", section.name)
            } else {
                format!(
                    "<context name={:?}>\n{}\n</context>",
                    section.name,
                    section.text.trim_end_matches('\n')
                )
            }
        })
        .collect();

    rendered.join("\n\n")
}

impl Context {
    /// The text the model reads for it.
    pub fn rendered(&self) -> String {
        render(&self.sections)
    }
}
