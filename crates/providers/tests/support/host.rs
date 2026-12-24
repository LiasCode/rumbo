//! The host's end of the protocol.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::Arc;

use rumbo_providers::{Addresses, Place, Which};
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf,
};
use tokio::task::JoinHandle;

use super::soon;

/// What the person answers, given what they were told.
pub type Answer = Box<dyn Fn(&[String]) -> String + Send>;

/// The same answer, whatever they were told.
pub fn always(text: &'static str) -> Answer {
    Box::new(move |_| text.to_string())
}

/// The host of a provider, which answers what the provider asks with
/// `answer`.
pub struct Host {
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    writer: WriteHalf<DuplexStream>,
    last: i64,
    /// What the provider said while it answered the last request.
    pub said: Vec<String>,
    /// What it said the model thought meanwhile, all together.
    pub thought: String,
    pub answer: Answer,
    serving: JoinHandle<()>,
}

/// The error a provider answers with: its code, and its message.
pub type Failed = (i64, String);

pub const TRANSIENT: i64 = 1;
pub const OVERFLOW: i64 = 2;

impl Host {
    /// Starts a provider whose credentials are in `home`, with the
    /// variables given in its environment.
    pub fn start(which: Which, home: &Path, variables: &[(&str, &str)]) -> Self {
        let variables: HashMap<String, String> = variables
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();

        let place = Place {
            credentials: home.join("credentials"),
            environment: Arc::new(move |name| variables.get(name).cloned()),
            browser: Arc::new(|_| Err(io::ErrorKind::NotFound.into())),
            chatgpt: Addresses::default(),
        };

        Self::of(which, place)
    }

    /// Starts a provider in `place`.
    pub fn of(which: Which, place: Place) -> Self {
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (reader, writer) = tokio::io::split(theirs);

        let serving = tokio::spawn(async move {
            rumbo_providers::serve(which, place, reader, writer)
                .await
                .unwrap();
        });

        let (reader, writer) = tokio::io::split(ours);

        Self {
            lines: BufReader::new(reader).lines(),
            writer,
            last: 0,
            said: Vec::new(),
            thought: String::new(),
            answer: always(""),
            serving,
        }
    }

    /// Sends a request, and returns its id.
    pub async fn send(&mut self, method: &str, params: Value) -> i64 {
        self.last += 1;
        self.said.clear();
        self.thought.clear();

        let line = rumbo_jsonrpc::request(self.last, method, &params).unwrap();

        self.write(line).await;

        self.last
    }

    pub async fn notify(&mut self, method: &str, params: Value) {
        self.write(rumbo_jsonrpc::notification(method, &params).unwrap())
            .await;
    }

    async fn write(&mut self, line: String) {
        self.writer
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }

    /// Waits for the answer to the request `id`.
    pub async fn answered(&mut self, id: i64) -> Result<Value, Failed> {
        loop {
            let line = soon(self.lines.next_line()).await.unwrap().unwrap();
            let message: Value = serde_json::from_str(&line).unwrap();

            match message["method"].as_str() {
                Some("delta") => {
                    assert_eq!(message["params"]["id"], id);

                    self.said
                        .push(message["params"]["text"].as_str().unwrap().to_string());
                }

                Some("thought") => {
                    assert_eq!(message["params"]["id"], id);

                    self.thought
                        .push_str(message["params"]["text"].as_str().unwrap());
                }

                Some("ask") => {
                    assert_eq!(message["params"]["secret"], true, "asked in the open");

                    let answer = json!({"text": (self.answer)(&self.said)});
                    let asked = message["id"].as_i64().unwrap();

                    self.write(rumbo_jsonrpc::result(asked, &answer).unwrap())
                        .await;
                }

                _ => {
                    assert_eq!(message["id"], id);

                    return match message.get("error") {
                        Some(error) => Err((
                            error["code"].as_i64().unwrap(),
                            error["message"].as_str().unwrap().to_string(),
                        )),
                        None => Ok(message["result"].clone()),
                    };
                }
            }
        }
    }

    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, Failed> {
        let id = self.send(method, params).await;

        self.answered(id).await
    }

    pub async fn initialize(&mut self, config: Value) -> Result<Value, Failed> {
        self.request("initialize", json!({"protocol": 1, "config": config}))
            .await
    }

    pub async fn complete(&mut self, params: Value) -> Result<Value, Failed> {
        self.request("complete", params).await
    }

    /// Calls a function that answers in words.
    pub async fn invoke(&mut self, name: &str) -> Result<String, Failed> {
        let answer = self.request("invoke", json!({"name": name})).await?;

        Ok(answer.as_str().unwrap().to_string())
    }

    /// Asks it to shut down, and waits until it has.
    pub async fn shutdown(mut self) {
        self.request("shutdown", json!({})).await.unwrap();

        soon(self.serving).await.unwrap();
    }
}

/// A conversation in which the person said `text` alone.
pub fn said(model: &str, text: &str) -> Value {
    json!({
        "model": model,
        "system": "be brief",
        "messages": [{"role": "user", "content": [{"type": "text", "text": text}]}],
    })
}
