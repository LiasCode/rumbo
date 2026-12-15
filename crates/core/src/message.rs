use serde::{Deserialize, Serialize};

/// Who a message is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
}

/// One turn of the conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<Block>,
}

impl Message {
    /// The tool calls the message makes, in order.
    pub fn calls(&self) -> impl Iterator<Item = &ToolCall> {
        self.content.iter().filter_map(|block| match block {
            Block::ToolCall(call) => Some(call),
            _ => None,
        })
    }
}

/// One piece of a message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Text {
        text: String,
        /// Pictures a person gave with what they said.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<Image>,
    },
    /// A call the model makes, in a message of its own.
    ToolCall(ToolCall),
    /// What a call returned, in a message of the user's turn.
    ToolResult(ToolResult),
    /// What whoever answered needs back as it was on later requests, such as
    /// signed reasoning. The loop carries it without reading it.
    Opaque { data: serde_json::Value },
}

impl Block {
    /// A block of text alone.
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            images: Vec::new(),
        }
    }
}

/// A picture the model is shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Image {
    /// What the data is, such as `image/png`.
    pub media_type: String,
    /// The picture, in base64.
    pub data: String,
}

/// A call to a tool, as the model made it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// The arguments as the model wrote them: a JSON object when they are
    /// well formed, which nothing has checked yet.
    pub args: String,
}

/// What a call to a tool returned.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    /// The id of the call it answers.
    pub id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
    /// What the result shows the model, such as a screenshot. The text says
    /// what each one is, for a model that cannot see it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Image>,
}
