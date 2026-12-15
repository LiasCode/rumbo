use serde::{Deserialize, Serialize};

use crate::message::{Block, Image, Message, Role, ToolResult};

/// The result given to a tool call that never got one, for example because
/// the run was cancelled. Model APIs reject a conversation where a call has
/// no result.
pub const INTERRUPTED: &str = "[interrupted before this tool call finished]";

/// The messages a model is asked to answer, kept in the form every model API
/// takes: the roles alternate, and every tool call has its result before
/// anything else is said.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Conversation {
    messages: Vec<Message>,
}

impl Conversation {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    pub fn into_messages(self) -> Vec<Message> {
        self.messages
    }

    /// Adds what the model is told in the user's turn: what the user asks or
    /// says, or a message from the harness.
    pub fn say(&mut self, said: impl Into<Said>) {
        self.interrupt();
        self.user(said.into().into());
    }

    /// Adds a message of the model's.
    pub fn answer(&mut self, content: Vec<Block>) {
        self.interrupt();

        self.messages.push(Message {
            role: Role::Assistant,
            content,
        });
    }

    /// Adds the result of a tool call.
    pub fn result(&mut self, result: ToolResult) {
        self.user(Block::ToolResult(result));
    }

    /// Closes the tool calls that have no result, each with [`INTERRUPTED`].
    pub fn interrupt(&mut self) {
        for id in self.pending() {
            self.result(ToolResult {
                id,
                text: INTERRUPTED.to_string(),
                is_error: true,
                images: Vec::new(),
            });
        }
    }

    /// Whether the conversation ends in the user's turn, which is when there
    /// is something for the model to answer.
    pub fn awaits_answer(&self) -> bool {
        self.messages
            .last()
            .is_some_and(|message| message.role == Role::User)
    }

    /// The ids of the calls in the model's last message that have no result.
    fn pending(&self) -> Vec<String> {
        let Some(last) = self
            .messages
            .iter()
            .rposition(|message| message.role == Role::Assistant)
        else {
            return Vec::new();
        };

        let answered: Vec<&str> = self.messages[last + 1..]
            .iter()
            .flat_map(|message| &message.content)
            .filter_map(|block| match block {
                Block::ToolResult(result) => Some(result.id.as_str()),
                _ => None,
            })
            .collect();

        self.messages[last]
            .calls()
            .filter(|call| !answered.contains(&call.id.as_str()))
            .map(|call| call.id.clone())
            .collect()
    }

    /// Appends a block to the current user message, starting one when the
    /// last message is not the user's.
    fn user(&mut self, block: Block) {
        if let Some(last) = self.messages.last_mut()
            && last.role == Role::User
        {
            last.content.push(block);
            return;
        }

        self.messages.push(Message {
            role: Role::User,
            content: vec![block],
        });
    }
}

/// Words for the model, and what a person gave with them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Said {
    #[serde(default)]
    pub text: String,
    /// The paths of the files a person gave.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// The pictures a person gave, in a conversation of when they could.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Image>,
}

impl Said {
    /// What the model reads of it: the text, and a line that names each
    /// file, which the model reads with its tools when it needs to.
    pub fn words(&self) -> String {
        let mut words = self.text.clone();

        for (index, file) in self.files.iter().enumerate() {
            if index == 0 && !words.is_empty() {
                words.push('\n');
            }

            if !words.is_empty() {
                words.push('\n');
            }

            words.push_str(&format!("[file given: {file}]"));
        }

        words
    }
}

impl<T: Into<String>> From<T> for Said {
    fn from(text: T) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
}

impl From<Said> for Block {
    fn from(said: Said) -> Self {
        Self::Text {
            text: said.words(),
            images: said.images,
        }
    }
}

impl From<Vec<Message>> for Conversation {
    fn from(messages: Vec<Message>) -> Self {
        Self { messages }
    }
}
