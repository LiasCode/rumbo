//! Reaching a server over HTTP: what its failures mean to the host, and
//! how an answer it streams is read.

use std::error::Error;
use std::mem;

use reqwest::{Client, RequestBuilder, Response, StatusCode};
use rumbo_serve::Failure;
use serde_json::Value;

/// How much of what a server says of a failure is told, in characters.
const TOLD: usize = 2000;

pub fn client() -> Result<Client, Failure> {
    Client::builder()
        .user_agent(concat!("rumbo/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| Failure::new(words(&error)))
}

/// Whether what a server says with a status is that the request did not fit
/// in the model's context, which each says in its own words, given here in
/// lowercase.
pub type Overflows = fn(StatusCode, &str) -> bool;

/// A request that has no answer to read.
pub struct Refused {
    /// What the server answered, when it did.
    pub status: Option<StatusCode>,
    pub failure: Failure,
}

/// Sends a request, and returns the answer of a server that took it.
pub async fn send(request: RequestBuilder, overflows: Overflows) -> Result<Response, Refused> {
    let response = request.send().await.map_err(|error| Refused {
        status: None,
        failure: lost(&error),
    })?;

    let status = response.status();

    if status.is_success() {
        return Ok(response);
    }

    // What cannot be read of it is not worth more than the status is.
    let said = response.text().await.unwrap_or_default();

    let failure = if is_temporary(status) {
        Failure::transient(refusal(status, &said))
    } else if overflows(status, &said.to_lowercase()) {
        Failure::overflow(refusal(status, &said))
    } else {
        Failure::new(refusal(status, &said))
    };

    Err(Refused {
        status: Some(status),
        failure,
    })
}

/// Whether the same request may be answered later.
fn is_temporary(status: StatusCode) -> bool {
    status.is_server_error()
        || matches!(
            status,
            StatusCode::REQUEST_TIMEOUT | StatusCode::CONFLICT | StatusCode::TOO_MANY_REQUESTS
        )
}

/// What a server answered, in words: its status, and the message it gives,
/// or all it says when it is not in the form the APIs share.
fn refusal(status: StatusCode, said: &str) -> String {
    let read: Option<Value> = serde_json::from_str(said).ok();

    let message = read
        .as_ref()
        .and_then(|read| read.pointer("/error/message")?.as_str())
        .unwrap_or(said)
        .trim();

    let mut told = status.as_str().to_string();

    if let Some(reason) = status.canonical_reason() {
        told.push(' ');
        told.push_str(reason);
    }

    if !message.is_empty() {
        told.push_str(": ");
        told.extend(message.chars().take(TOLD));
    }

    told
}

/// A request that never got its answer, or not all of it, is worth sending
/// again, unless it could not even be written.
fn lost(error: &reqwest::Error) -> Failure {
    if error.is_builder() {
        Failure::new(words(error))
    } else {
        Failure::transient(words(error))
    }
}

/// An error with what caused it, which is where the reason is.
fn words(error: &reqwest::Error) -> String {
    let mut said = error.to_string();
    let mut cause = error.source();

    while let Some(error) = cause {
        said.push_str(&format!(": {error}"));
        cause = error.source();
    }

    said
}

/// An answer that comes as server-sent events.
pub struct Events {
    response: Response,
    /// What came and was not read yet.
    held: Vec<u8>,
    /// How much of it is known to have no end of a line.
    looked: usize,
}

impl Events {
    pub fn new(response: Response) -> Self {
        Self {
            response,
            held: Vec::new(),
            looked: 0,
        }
    }

    /// The data of the next event, or nothing once the answer ended. These
    /// APIs write it all in one line, and say in it what the event is.
    pub async fn next(&mut self) -> Result<Option<String>, Failure> {
        while let Some(line) = self.line().await? {
            if let Some(data) = line.strip_prefix("data:").map(str::trim)
                && !data.is_empty()
            {
                return Ok(Some(data.to_string()));
            }
        }

        Ok(None)
    }

    async fn line(&mut self) -> Result<Option<String>, Failure> {
        loop {
            if let Some(end) = memchr::memchr(b'\n', &self.held[self.looked..]) {
                let rest = self.held.split_off(self.looked + end + 1);

                return Ok(Some(self.taken(rest)));
            }

            self.looked = self.held.len();

            match self.response.chunk().await {
                Ok(Some(bytes)) => self.held.extend_from_slice(&bytes),
                Ok(None) if self.held.is_empty() => return Ok(None),
                Ok(None) => return Ok(Some(self.taken(Vec::new()))),
                Err(error) => return Err(lost(&error)),
            }
        }
    }

    /// What is held, as a line, leaving `rest`.
    fn taken(&mut self, rest: Vec<u8>) -> String {
        let line = mem::replace(&mut self.held, rest);

        self.looked = 0;

        String::from_utf8_lossy(&line).trim_end().to_string()
    }
}
