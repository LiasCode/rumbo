//! A provider served to a host, as the host sees it: each test writes the
//! host's lines and reads the provider's.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use rumbo_serve::wire::{Block, Complete, Completed, Message, Role, Stop, Usage};
use rumbo_serve::{Caller, Failure, Hello, Provider};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};
use tokio::task::JoinHandle;

/// A provider that answers with the last block it was sent, and has the
/// functions the tests need.
struct Echo {
    /// How many of the requests that wait were let go.
    dropped: Arc<AtomicUsize>,
}

struct Waiting(Arc<AtomicUsize>);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[async_trait]
impl Provider for Echo {
    async fn complete(&self, params: Complete, caller: &Caller) -> Result<Completed, Failure> {
        let last = params.messages.last().and_then(|last| last.content.last());

        let Some(last) = last else {
            return Err(Failure::overflow("nothing to answer"));
        };

        caller.say("so ");
        caller.say("be it");

        Ok(Completed {
            message: Message {
                role: Role::Assistant,
                content: vec![last.clone(), Block::call("1", "read", "{\"path\": ")],
            },
            stop: Stop::ToolCalls,
            usage: Usage::default(),
            context_window: params.max_tokens.map(u64::from),
        })
    }

    async fn invoke(
        &self,
        name: &str,
        params: Option<Value>,
        caller: &Caller,
    ) -> Result<Value, Failure> {
        match name {
            "greet" => {
                let who = caller.ask("Who are you?", false).await?;

                caller.say("one moment");

                Ok(json!({"hello": who, "params": params}))
            }

            "wait" => {
                let _waiting = Waiting(self.dropped.clone());

                caller.say("waiting");

                std::future::pending().await
            }

            _ => Err(Failure::transient("not now").of(name)),
        }
    }
}

struct Host {
    lines: Lines<BufReader<DuplexStream>>,
    writer: DuplexStream,
    serving: JoinHandle<std::io::Result<()>>,
    dropped: Arc<AtomicUsize>,
}

impl Host {
    fn start() -> Self {
        let (reader, theirs) = tokio::io::duplex(4096);
        let (ours, writer) = tokio::io::duplex(4096);
        let dropped: Arc<AtomicUsize> = Arc::default();
        let counted = dropped.clone();

        let start = move |config: Option<Value>| {
            let config = config.unwrap_or_default();

            if config["broken"] == true {
                return Err(Failure::new("it is broken"));
            }

            let hello = Hello {
                name: "echo",
                config,
                ..Hello::default()
            };

            Ok((
                Echo {
                    dropped: counted.clone(),
                },
                hello,
            ))
        };

        Self {
            lines: BufReader::new(ours).lines(),
            writer: theirs,
            serving: tokio::spawn(rumbo_serve::serve(start, reader, writer)),
            dropped,
        }
    }

    async fn started() -> Self {
        let mut host = Self::start();

        host.tell(json!({"id": 0, "method": "initialize", "params": {"protocol": 1}}))
            .await;

        assert_eq!(host.heard().await["result"]["protocol"], 1);

        host
    }

    /// Calls the function that waits, and returns once it does: one that is
    /// cancelled before it starts has nothing to let go.
    async fn wait(&mut self, id: i64) {
        self.tell(json!({"id": id, "method": "invoke", "params": {"name": "wait"}}))
            .await;

        assert_eq!(
            self.heard().await["params"],
            json!({"id": id, "text": "waiting"})
        );
    }

    async fn tell(&mut self, message: Value) {
        self.writer
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn heard(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(10), self.lines.next_line())
            .await
            .expect("nothing was said");

        serde_json::from_str(&line.unwrap().unwrap()).unwrap()
    }
}

#[tokio::test]
async fn it_starts_with_what_was_chosen_for_it() {
    let mut host = Host::start();

    host.tell(json!({"id": 1, "method": "complete", "params": {"model": "m", "messages": []}}))
        .await;

    assert_eq!(
        host.heard().await["error"]["message"],
        "complete came before initialize"
    );

    host.tell(json!({"id": 2, "method": "initialize", "params": {"config": {"broken": true}}}))
        .await;

    assert_eq!(host.heard().await["error"]["message"], "it is broken");

    host.tell(json!({"id": 3, "method": "initialize", "params": {"config": {"most": 3}}}))
        .await;

    assert_eq!(
        host.heard().await,
        json!({"jsonrpc": "2.0", "id": 3,
            "result": {"protocol": 1, "name": "echo", "config": {"most": 3}}})
    );
}

#[tokio::test]
async fn a_conversation_comes_and_its_answer_goes_as_the_protocol_says() {
    let mut host = Host::started().await;

    let image = json!({"media_type": "image/png", "data": "AA=="});

    for block in [
        json!({"type": "text", "text": "hi", "images": [image]}),
        json!({"type": "tool_result", "id": "7", "text": "no", "is_error": true}),
        json!({"type": "opaque", "data": {"b": 1.0, "a": [null]}}),
    ] {
        host.tell(json!({"id": 1, "method": "complete", "params": {
            "model": "m",
            "max_tokens": 0,
            "messages": [{"role": "user", "content": [
                block,
                {"type": "hologram", "depth": 3},
            ]}],
        }}))
        .await;

        for text in ["so ", "be it"] {
            assert_eq!(
                host.heard().await,
                json!({"jsonrpc": "2.0", "method": "delta", "params": {"id": 1, "text": text}})
            );
        }

        // A block of a type that is not known is as if it were not there,
        // and arguments that are not JSON travel as a string.
        assert_eq!(
            host.heard().await["result"],
            json!({
                "message": {"role": "assistant", "content": [
                    block,
                    {"type": "tool_call", "id": "1", "name": "read", "args": "{\"path\": "},
                ]},
                "stop": "tool_calls",
                "usage": {"input": 0, "output": 0, "cache_read": 0, "cache_write": 0},
            })
        );
    }

    host.tell(json!({"id": 2, "method": "complete", "params": {"model": "m", "messages": []}}))
        .await;

    assert_eq!(
        host.heard().await["error"],
        json!({"code": 2, "message": "nothing to answer"})
    );
}

#[tokio::test]
async fn a_function_talks_with_the_person_meanwhile() {
    let mut host = Host::started().await;

    host.tell(
        json!({"id": 5, "method": "invoke", "params": {"name": "greet", "params": {"a": 1}}}),
    )
    .await;

    let asked = host.heard().await;

    assert_eq!(asked["method"], "ask");
    assert_eq!(
        asked["params"],
        json!({"id": 5, "text": "Who are you?", "secret": false})
    );

    // It can be answered, or another request can be, while one waits.
    host.tell(json!({"id": 6, "method": "invoke", "params": {"name": "dance"}}))
        .await;

    assert_eq!(
        host.heard().await,
        json!({"jsonrpc": "2.0", "id": 6, "error": {"code": 1, "message": "dance: not now"}})
    );

    host.tell(json!({"id": asked["id"], "result": {"text": "Ada"}}))
        .await;

    assert_eq!(host.heard().await["params"]["text"], "one moment");
    assert_eq!(
        host.heard().await["result"],
        json!({"hello": "Ada", "params": {"a": 1}})
    );

    // A person who declines ends it.
    host.tell(json!({"id": 7, "method": "invoke", "params": {"name": "greet"}}))
        .await;

    let asked = host.heard().await;

    host.tell(json!({"id": asked["id"], "error": {"code": -32603, "message": "declined"}}))
        .await;

    assert_eq!(host.heard().await["error"]["message"], "declined");
}

#[tokio::test]
async fn what_is_not_understood_is_said_or_skipped() {
    let mut host = Host::started().await;

    host.writer.write_all(b"a stray print\n\n").await.unwrap();

    // An answer nobody waits for, a cancel of what does not run, and a
    // notification that is not known.
    host.tell(json!({"id": 40, "result": {}})).await;
    host.tell(json!({"method": "cancel", "params": {"id": 40}}))
        .await;
    host.tell(json!({"method": "news", "params": {}})).await;

    host.tell(json!({"id": 1, "method": "dance"})).await;

    assert_eq!(
        host.heard().await["error"],
        json!({"code": -32601, "message": "unknown method: dance"})
    );

    host.tell(json!({"id": 2, "method": "complete", "params": {"model": 3}}))
        .await;

    assert_eq!(host.heard().await["error"]["code"], -32602);
}

#[tokio::test]
async fn what_is_cancelled_is_dropped_and_answered() {
    let mut host = Host::started().await;

    for id in [1, 2] {
        host.wait(id).await;
    }

    host.tell(json!({"method": "cancel", "params": {"id": 2}}))
        .await;

    let answer = host.heard().await;

    assert_eq!(answer["id"], 2);
    assert_eq!(answer["error"]["message"], "cancelled");
    assert_eq!(host.dropped.load(Ordering::Relaxed), 1);

    // What still runs ends with it.
    host.tell(json!({"id": 3, "method": "shutdown"})).await;

    assert_eq!(
        host.heard().await,
        json!({"jsonrpc": "2.0", "id": 3, "result": {}})
    );
    assert_eq!(host.heard().await["id"], 1);
    assert!(host.lines.next_line().await.unwrap().is_none());

    host.serving.await.unwrap().unwrap();

    assert_eq!(host.dropped.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn it_ends_when_the_host_has_gone() {
    let mut host = Host::started().await;

    host.wait(1).await;

    drop(host.writer);
    drop(host.lines);

    host.serving.await.unwrap().unwrap();

    assert_eq!(host.dropped.load(Ordering::Relaxed), 1);
}
