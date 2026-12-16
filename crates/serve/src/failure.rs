use std::io;

use rumbo_jsonrpc as jsonrpc;

/// The error codes a program chooses: a failure worth sending again, and a
/// request that did not fit in the model's context.
const TRANSIENT: i64 = 1;
const OVERFLOW: i64 = 2;

/// Why a request has no result, for the person, and for the host to know
/// what to do about it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct Failure {
    pub(crate) code: i64,
    pub(crate) message: String,
}

impl Failure {
    /// A failure that sending the request again does not help.
    pub fn new(message: impl Into<String>) -> Self {
        Self::coded(jsonrpc::INTERNAL, message)
    }

    /// One that may not happen again: the host waits, and sends the same
    /// request a few times more.
    pub fn transient(message: impl Into<String>) -> Self {
        Self::coded(TRANSIENT, message)
    }

    /// The request did not fit in the model's context: the host summarizes
    /// the conversation, and sends that.
    pub fn overflow(message: impl Into<String>) -> Self {
        Self::coded(OVERFLOW, message)
    }

    /// Whether it may not happen again.
    pub fn is_transient(&self) -> bool {
        self.code == TRANSIENT
    }

    /// Whether the request did not fit in the model's context.
    pub fn is_overflow(&self) -> bool {
        self.code == OVERFLOW
    }

    /// The same failure, as one that may not happen again.
    pub fn passing(self) -> Self {
        Self {
            code: TRANSIENT,
            ..self
        }
    }

    pub(crate) fn coded(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// The same failure, with what it made fail said before it.
    pub fn of(self, what: &str) -> Self {
        Self {
            message: format!("{what}: {}", self.message),
            ..self
        }
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::new(error.to_string())
    }
}
