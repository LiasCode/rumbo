//! JSON-RPC 2.0 messages, one to a line: the framing the protocols of rumbo
//! share. What the messages say is each protocol's own.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

/// The error codes JSON-RPC has that the protocols use.
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL: i64 = -32603;

/// A message to write. Which of its fields it has says what it is.
#[derive(Serialize)]
struct Outgoing<'a, T> {
    jsonrpc: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    method: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<&'a T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<&'a T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Failure>,
}

impl<T> Outgoing<'_, T> {
    const EMPTY: Self = Self {
        jsonrpc: "2.0",
        id: None,
        method: None,
        params: None,
        result: None,
        error: None,
    };
}

/// The line of a request: it has an id, which its answer carries.
pub fn request<P: Serialize>(id: i64, method: &str, params: &P) -> serde_json::Result<String> {
    serde_json::to_string(&Outgoing {
        id: Some(id),
        method: Some(method),
        params: Some(params),
        ..Outgoing::EMPTY
    })
}

/// The line of a notification: a message that is not answered.
pub fn notification<P: Serialize>(method: &str, params: &P) -> serde_json::Result<String> {
    serde_json::to_string(&Outgoing {
        method: Some(method),
        params: Some(params),
        ..Outgoing::EMPTY
    })
}

/// The line that answers the request `id` with its result.
pub fn result<R: Serialize>(id: i64, result: &R) -> serde_json::Result<String> {
    serde_json::to_string(&Outgoing {
        id: Some(id),
        result: Some(result),
        ..Outgoing::EMPTY
    })
}

/// The line that answers the request `id` with why it has no result.
pub fn failure(id: i64, code: i64, message: &str) -> serde_json::Result<String> {
    serde_json::to_string(&Outgoing::<()> {
        id: Some(id),
        error: Some(Failure {
            code,
            message: message.to_string(),
        }),
        ..Outgoing::EMPTY
    })
}

/// A message that was read: an answer when it has no method, and a
/// notification or a request when it has one.
#[derive(Debug, Deserialize)]
pub struct Incoming {
    pub id: Option<i64>,
    pub method: Option<String>,
    pub params: Option<Box<RawValue>>,
    pub result: Option<Box<RawValue>>,
    pub error: Option<Failure>,
}

impl Incoming {
    /// The message a line holds, or nothing when the line is not one: such
    /// a line is skipped, so a stray print does not break a connection.
    pub fn parse(line: &str) -> Option<Self> {
        serde_json::from_str(line).ok()
    }

    /// The params, read as `T`, or nothing when they are not that.
    pub fn params<T: DeserializeOwned>(&self) -> Option<T> {
        serde_json::from_str(self.params.as_ref()?.get()).ok()
    }
}

/// A JSON-RPC error.
#[derive(Debug, Serialize, Deserialize)]
pub struct Failure {
    pub code: i64,
    #[serde(default)]
    pub message: String,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn written(line: serde_json::Result<String>) -> Value {
        serde_json::from_str(&line.unwrap()).unwrap()
    }

    #[test]
    fn each_kind_of_message_has_the_fields_that_say_what_it_is() {
        assert_eq!(
            written(request(7, "run", &json!({"objective": "go"}))),
            json!({"jsonrpc": "2.0", "id": 7, "method": "run", "params": {"objective": "go"}})
        );

        assert_eq!(
            written(notification("cancel", &json!({"id": 7}))),
            json!({"jsonrpc": "2.0", "method": "cancel", "params": {"id": 7}})
        );

        assert_eq!(
            written(result(7, &json!({"status": "done"}))),
            json!({"jsonrpc": "2.0", "id": 7, "result": {"status": "done"}})
        );

        assert_eq!(
            written(failure(7, INVALID_PARAMS, "no")),
            json!({"jsonrpc": "2.0", "id": 7, "error": {"code": -32602, "message": "no"}})
        );
    }

    #[test]
    fn a_line_that_is_not_a_message_is_nothing() {
        assert!(Incoming::parse("a stray print").is_none());

        let message =
            Incoming::parse(r#"{"id": 2, "method": "ask", "params": {"text": "Code?"}}"#).unwrap();

        assert_eq!(message.id, Some(2));
        assert_eq!(message.method.as_deref(), Some("ask"));
        assert_eq!(message.params::<Value>(), Some(json!({"text": "Code?"})));
        assert_eq!(message.params::<Vec<String>>(), None);
    }
}
