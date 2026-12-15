use crate::message::{Block, Message, Role, ToolResult};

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
    pub fn say(&mut self, text: impl Into<String>) {
        self.interrupt();
        self.user(Block::Text { text: text.into() });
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

/// What the model reads of what a person said: the text, and a line that
/// names each file given with it, which the model reads with its tools when
/// it needs to.
pub fn said(text: &str, files: &[String]) -> String {
    let mut said = text.to_string();

    for (index, file) in files.iter().enumerate() {
        if index == 0 && !said.is_empty() {
            said.push('\n');
        }

        if !said.is_empty() {
            said.push('\n');
        }

        said.push_str(&format!("[file given: {file}]"));
    }

    said
}

impl From<Vec<Message>> for Conversation {
    fn from(messages: Vec<Message>) -> Self {
        Self { messages }
    }
}
