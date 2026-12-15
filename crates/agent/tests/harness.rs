//! The harness as a front end sees it: a host that works in a session.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use rumbo_agent::{Error, Settings, Source, serve};
use rumbo_core::{Block, CancellationToken, OnText, Stop};
use rumbo_provider::{
    Choice, CompleteParams, Completion, Description, Provider, ProviderError, Usage,
};
use rumbo_session::{SessionError, Store};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

/// A provider that answers with what it was sent: the model, how many
/// messages, and the last thing the user's turn said. Its first `held`
/// requests wait until the test lets them go.
#[derive(Default)]
struct Canned {
    held: AtomicUsize,
    asked: Notify,
    go: Notify,
}

#[async_trait]
impl Provider for Canned {
    async fn complete(
        &self,
        params: CompleteParams<'_>,
        on_text: &mut OnText<'_>,
    ) -> Result<Completion, ProviderError> {
        let hold = self
            .held
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |held| {
                held.checked_sub(1)
            })
            .is_ok();

        if hold {
            self.asked.notify_one();
            self.go.notified().await;
        }

        let last = match params.messages.last().and_then(|last| last.content.last()) {
            Some(Block::Text { text }) => text.as_str(),
            _ => "",
        };

        let text = format!(
            "{} {} heard {} messages, last: {last}",
            params.model,
            params.options.map(Value::to_string).unwrap_or_default(),
            params.messages.len()
        );

        on_text(&text);

        Ok(Completion {
            content: vec![Block::Text { text }],
            stop: Stop::End,
            usage: Usage {
                input: 10,
                output: 5,
                cache_read: 0,
                cache_write: 0,
            },
            context_window: Some(200_000),
        })
    }
}

#[async_trait]
impl Source for Canned {
    async fn describe(&self) -> Result<Description, ProviderError> {
        Ok(Description {
            options: vec![Choice {
                name: "effort".to_string(),
                ..Choice::default()
            }],
            ..Description::default()
        })
    }

    async fn close(&self) {}
}

/// A front end by hand, and the harness that serves it.
struct FrontEnd {
    lines: Lines<BufReader<DuplexStream>>,
    writer: DuplexStream,
    /// What the host said when the connection opened.
    hello: Value,
    provider: Arc<Canned>,
    /// Ends the harness from outside, as a signal does.
    stop: CancellationToken,
    served: JoinHandle<Result<(), Error>>,
}

impl FrontEnd {
    async fn send(&mut self, message: Value) {
        self.writer
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
    }

    /// The next message of the host, or nothing once it closed the
    /// connection.
    async fn next(&mut self) -> Option<Value> {
        let line = soon(self.lines.next_line()).await.unwrap()?;

        Some(serde_json::from_str(&line).unwrap())
    }

    /// Sends a request and returns its answer, with the events told
    /// before it.
    async fn ask(&mut self, id: i64, method: &str, params: Value) -> (Value, Vec<Value>) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;

        self.until(id).await
    }

    /// Reads until the answer to the request `id`, which it returns with
    /// the events told before it.
    async fn until(&mut self, id: i64) -> (Value, Vec<Value>) {
        let mut events = Vec::new();

        loop {
            let message = self.next().await.expect("the host closed the connection");

            if message["id"] == id {
                return (message, events);
            }

            if message["method"] == "event" {
                events.push(message["params"].clone());
            }
        }
    }

    /// Closes the connection, and waits for the harness to end.
    async fn close(mut self) {
        self.writer.shutdown().await.unwrap();

        while self.next().await.is_some() {}

        soon(self.served).await.unwrap().unwrap();
    }
}

/// Waits for what the test expects to happen, and fails when it does not.
async fn soon<T>(expected: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), expected)
        .await
        .expect("it did not happen")
}

fn settings(data: &Path, session: Option<&str>, model: &str) -> Settings {
    Settings {
        data: data.to_path_buf(),
        dir: data.join("work"),
        session: session.map(str::to_string),
        provider: "canned".to_string(),
        model: model.to_string(),
        options: Some(json!({"effort": "low", "verbose": true})),
        ..Settings::default()
    }
}

/// Starts a harness and the front end it serves, which says hello back.
async fn start(settings: Settings, held: usize) -> FrontEnd {
    let (to_host, host_reads) = tokio::io::duplex(1 << 16);
    let (host_writes, from_host) = tokio::io::duplex(1 << 16);

    let provider = Arc::new(Canned {
        held: AtomicUsize::new(held),
        ..Canned::default()
    });

    let source: Arc<dyn Source> = provider.clone();
    let stop = CancellationToken::new();

    let served = tokio::spawn(serve(
        host_reads,
        host_writes,
        settings,
        stop.clone(),
        |_| source,
    ));

    let mut front = FrontEnd {
        lines: BufReader::new(from_host).lines(),
        writer: to_host,
        hello: Value::Null,
        provider,
        stop,
        served,
    };

    let hello = front.next().await.expect("the host said nothing");

    front
        .send(json!({"id": hello["id"], "result": {"protocol": 3, "name": "test"}}))
        .await;

    front.hello = hello["params"].clone();

    front
}

/// The kinds of the entries a session holds, a note by what it says.
fn kinds(data: &Path, id: &str) -> Vec<String> {
    std::fs::read_to_string(data.join("sessions").join(id).join("entries.jsonl"))
        .unwrap()
        .lines()
        .map(|line| {
            let line: Value = serde_json::from_str(line).unwrap();

            match line["kind"].as_str().unwrap() {
                "note" => line["payload"]["type"].as_str().unwrap().to_string(),
                kind => kind.to_string(),
            }
        })
        .collect()
}

#[tokio::test]
async fn the_first_run_makes_the_session_and_the_next_harness_continues_it() {
    let data = tempfile::tempdir().unwrap();
    let mut front = start(settings(data.path(), None, "small"), 0).await;

    assert_eq!(front.hello["protocol"], 3);
    assert_eq!(front.hello["provider"], "canned");
    assert_eq!(front.hello["model"], "small");
    assert_eq!(front.hello["functions"][0]["name"], "quit");
    assert!(front.hello.get("session").is_none());

    // A new session holds nothing, and has no id.
    let (history, _) = front.ask(1, "history", json!({})).await;

    assert_eq!(history["result"], json!({"events": []}));

    let (answer, events) = front
        .ask(
            2,
            "run",
            json!({"objective": "say hi\nplease", "files": ["notes.txt"]}),
        )
        .await;

    let id = answer["result"]["session"].as_str().unwrap().to_string();

    assert_eq!(answer["result"]["status"], "done");

    // What the run tells names its session from its first event.
    assert_eq!(events.len(), 2);
    assert!(
        events
            .iter()
            .all(|event| event["run"] == 2 && event["session"] == id.as_str())
    );

    assert_eq!(
        events[0]["text"],
        "small {\"effort\":\"low\",\"verbose\":true} heard 1 messages, last: say hi\nplease\n\n[file given: notes.txt]"
    );

    assert_eq!(events[1]["type"], "turn");
    assert_eq!(
        kinds(data.path(), &id),
        ["system", "user", "assistant", "done"]
    );

    let info = Store::new(data.path()).session(&id).unwrap();

    assert_eq!(
        (info.title.as_str(), info.model.as_str()),
        ("say hi", "small")
    );
    assert_eq!(info.dir, data.path().join("work").display().to_string());

    // The session is told as its run told it.
    let (history, _) = front.ask(3, "history", json!({})).await;
    let told = history["result"]["events"].as_array().unwrap();
    let types: Vec<_> = told
        .iter()
        .map(|event| event["type"].as_str().unwrap())
        .collect();

    assert_eq!(history["result"]["session"], id.as_str());
    assert_eq!(types, ["objective", "text", "turn", "ended"]);
    assert_eq!(told[0]["files"], json!(["notes.txt"]));
    assert_eq!(told[1]["text"], events[0]["text"]);
    assert_eq!(told[3]["status"], "done");

    let (asked, _) = front.ask(4, "recall", json!({})).await;

    assert_eq!(asked["result"], json!({"asked": ["say hi\nplease"]}));

    // While this harness lives the session is its own.
    let taken = serve(
        tokio::io::empty(),
        tokio::io::sink(),
        settings(data.path(), Some(&id), ""),
        CancellationToken::new(),
        |_| Arc::new(Canned::default()),
    )
    .await;

    assert!(matches!(
        taken,
        Err(Error::Session(SessionError::Locked(_)))
    ));

    front.close().await;

    // Another harness continues it, with what the session uses.
    let mut front = start(settings(data.path(), Some(&id), ""), 0).await;

    assert_eq!(front.hello["session"], id.as_str());
    assert_eq!(front.hello["title"], "say hi");
    assert_eq!(front.hello["model"], "small");
    assert_eq!(
        front.hello["dir"],
        data.path().join("work").display().to_string()
    );

    let (history, _) = front.ask(1, "history", json!({})).await;

    assert_eq!(history["result"]["events"].as_array().unwrap().len(), 4);

    let (answer, events) = front.ask(2, "run", json!({"objective": "and again"})).await;

    assert_eq!(
        answer["result"],
        json!({"status": "done", "session": id.as_str()})
    );
    assert!(
        events[0]["text"]
            .as_str()
            .unwrap()
            .contains("heard 3 messages, last: and again")
    );

    front.close().await;
}

#[tokio::test]
async fn a_run_that_was_cancelled_is_continued_where_it_stopped() {
    let data = tempfile::tempdir().unwrap();
    let mut front = start(settings(data.path(), None, "small"), 1).await;

    // There is nothing to continue before there is a run.
    let (refused, _) = front.ask(1, "run", json!({"resume": true})).await;

    assert_eq!(
        refused["error"]["message"],
        "nothing to resume: the last run of this session finished"
    );

    front
        .send(json!({"id": 2, "method": "run", "params": {"objective": "take your time"}}))
        .await;

    soon(front.provider.asked.notified()).await;
    front
        .send(json!({"method": "cancel", "params": {"run": 2}}))
        .await;

    let (answer, _) = front.until(2).await;
    let id = answer["result"]["session"].as_str().unwrap().to_string();

    assert_eq!(answer["result"]["status"], "cancelled");
    assert_eq!(kinds(data.path(), &id), ["system", "user", "cancelled"]);

    let (answer, events) = front.ask(3, "run", json!({"resume": true})).await;

    assert_eq!(answer["result"]["status"], "done");
    assert!(
        events[0]["text"]
            .as_str()
            .unwrap()
            .contains("last: [harness] The run was interrupted")
    );

    assert_eq!(
        kinds(data.path(), &id),
        [
            "system",
            "user",
            "cancelled",
            "harness",
            "assistant",
            "done"
        ]
    );

    // A run that finished has nothing to continue.
    let (refused, _) = front.ask(4, "run", json!({"resume": true})).await;

    assert_eq!(refused["error"]["code"], -32602);

    front.close().await;
}

#[tokio::test]
async fn a_run_uses_what_it_chooses_over_what_is_in_force() {
    let data = tempfile::tempdir().unwrap();
    let mut front = start(settings(data.path(), None, ""), 0).await;

    let (refused, _) = front.ask(1, "run", json!({"objective": "go"})).await;

    assert_eq!(
        refused["error"]["message"],
        "no model is chosen; give the run one with model"
    );

    // A run that was refused made no session.
    assert!(Store::new(data.path()).sessions(None).unwrap().is_empty());

    let (answer, events) = front
        .ask(
            2,
            "run",
            json!({"objective": "go", "model": "big", "options": {"effort": "high"}}),
        )
        .await;

    let id = answer["result"]["session"].as_str().unwrap().to_string();

    assert!(
        events[0]["text"]
            .as_str()
            .unwrap()
            .starts_with("big {\"effort\":\"high\",\"verbose\":true} heard 1 messages")
    );

    // The answer is kept with what it was asked with.
    let entries = Store::new(data.path()).entries(&id).unwrap();

    let rumbo_session::Record::Assistant(answer) = &entries[2].record else {
        panic!("the third entry is not the answer");
    };

    assert_eq!(
        (answer.provider.as_str(), answer.model.as_str()),
        ("canned", "big")
    );
    assert_eq!(
        answer.options,
        Some(json!({"effort": "high", "verbose": true}))
    );
    assert_eq!(answer.window, Some(200_000));

    let (described, _) = front.ask(3, "describe", json!({})).await;

    assert_eq!(described["result"]["provider"], "canned");
    assert_eq!(
        described["result"]["offers"],
        json!({"options": [{"name": "effort"}]})
    );

    front.close().await;
}

#[tokio::test]
async fn what_a_person_says_to_a_run_is_kept_before_it_is_answered() {
    let data = tempfile::tempdir().unwrap();
    let mut front = start(settings(data.path(), None, "small"), 1).await;

    front
        .send(json!({"id": 1, "method": "run", "params": {"objective": "go"}}))
        .await;

    soon(front.provider.asked.notified()).await;

    front
        .send(json!({"id": 2, "method": "steer", "params": {"text": "in English", "files": ["a.png"]}}))
        .await;

    // Once something after it is answered, the steer is held for the run.
    front.ask(3, "recall", json!({})).await;
    front.provider.go.notify_one();

    let (steered, _) = front.until(2).await;
    let (answer, events) = front.until(1).await;
    let id = answer["result"]["session"].as_str().unwrap().to_string();

    assert_eq!(steered["result"], json!({}));
    assert!(
        events[0]["text"]
            .as_str()
            .unwrap()
            .contains("heard 3 messages, last: in English\n\n[file given: a.png]")
    );

    assert_eq!(
        kinds(data.path(), &id),
        ["system", "user", "assistant", "steer", "assistant", "done"]
    );

    let (history, _) = front.ask(4, "history", json!({})).await;

    assert_eq!(history["result"]["events"][3]["type"], "steer");

    // The host quits when it is asked to, and the connection is over.
    let (quit, _) = front
        .ask(5, "invoke", json!({"target": "host", "name": "quit"}))
        .await;

    assert_eq!(quit["result"]["state"]["session"], id.as_str());
    assert_eq!(front.next().await, None);

    soon(front.served).await.unwrap().unwrap();
}

#[tokio::test]
async fn the_options_the_provider_is_configured_with_are_under_those_chosen() {
    let data = tempfile::tempdir().unwrap();

    let configured = Settings {
        // Of its configuration the provider describes only effort as an
        // option, so the rest does not go with a request.
        config: Some(json!({"effort": "medium", "base_url": "http://localhost"})),
        options: Some(json!({"verbose": true})),
        ..settings(data.path(), None, "small")
    };

    let mut front = start(configured, 0).await;

    let (described, _) = front.ask(1, "describe", json!({})).await;

    assert_eq!(
        described["result"]["options"],
        json!({"effort": "medium", "verbose": true})
    );

    let (answer, events) = front.ask(2, "run", json!({"objective": "go"})).await;
    let id = answer["result"]["session"].as_str().unwrap().to_string();

    assert!(
        events[0]["text"]
            .as_str()
            .unwrap()
            .starts_with("small {\"effort\":\"medium\",\"verbose\":true} heard")
    );

    let (_, events) = front
        .ask(
            3,
            "run",
            json!({"objective": "go", "options": {"effort": "high"}}),
        )
        .await;

    assert!(
        events[0]["text"]
            .as_str()
            .unwrap()
            .starts_with("small {\"effort\":\"high\",\"verbose\":true} heard")
    );

    // The session keeps what was chosen for it, not what the provider is
    // configured with, which can change under it.
    let info = Store::new(data.path()).session(&id).unwrap();

    assert_eq!(info.options, Some(json!({"verbose": true})));

    front.close().await;
}

#[tokio::test]
async fn what_a_session_chose_for_one_provider_is_not_for_another() {
    let data = tempfile::tempdir().unwrap();
    let mut front = start(settings(data.path(), None, "small"), 0).await;

    let (answer, _) = front.ask(1, "run", json!({"objective": "go"})).await;
    let id = answer["result"]["session"].as_str().unwrap().to_string();

    front.close().await;

    let other = Settings {
        provider: "other".to_string(),
        options: None,
        ..settings(data.path(), Some(&id), "")
    };

    let mut front = start(other, 0).await;

    assert_eq!(front.hello["provider"], "other");
    assert_eq!(front.hello["model"], "");

    let (described, _) = front.ask(1, "describe", json!({})).await;

    assert!(described["result"].get("options").is_none());

    front.close().await;
}

#[tokio::test]
async fn a_harness_that_is_stopped_from_outside_leaves_its_run_cancelled() {
    let data = tempfile::tempdir().unwrap();
    let mut front = start(settings(data.path(), None, "small"), 1).await;

    front
        .send(json!({"id": 1, "method": "run", "params": {"objective": "go"}}))
        .await;

    soon(front.provider.asked.notified()).await;
    front.stop.cancel();

    // The connection is over, as when the front end goes away.
    while front.next().await.is_some() {}

    soon(front.served).await.unwrap().unwrap();

    let sessions = Store::new(data.path()).sessions(None).unwrap();

    assert_eq!(
        kinds(data.path(), &sessions[0].id),
        ["system", "user", "cancelled"]
    );
}
