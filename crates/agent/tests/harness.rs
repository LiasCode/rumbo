//! The harness as a front end sees it: a host that works in a session.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rumbo_agent::{
    Change, Configuration, Error, Limits, Row, Section, Set, Settings, Source, request, serve,
};
use rumbo_core::{Block, CancellationToken, Stop};
use rumbo_provider::{
    Choice, CompleteParams, Completion, Description, Diagnostics, Dialog, Function, Listing,
    OnPiece, Piece, Provider, ProviderError, Usage,
};
use rumbo_session::{SessionError, Store};
use serde_json::value::{RawValue, to_raw_value};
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
    /// What each request costs, when it is not the usual.
    usage: Mutex<Option<Usage>>,
    /// How many of the requests that come next do not fit, besides those
    /// for a summary.
    overflowing: AtomicUsize,
}

/// Takes one from `left`, and says whether there was any.
fn one_of(left: &AtomicUsize) -> bool {
    left.try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
        left.checked_sub(1)
    })
    .is_ok()
}

#[async_trait]
impl Provider for Canned {
    async fn complete(
        &self,
        params: CompleteParams<'_>,
        on_piece: &mut OnPiece<'_>,
    ) -> Result<Completion, ProviderError> {
        if one_of(&self.held) {
            self.asked.notify_one();
            self.go.notified().await;
        }

        let last = match params.messages.last().and_then(|last| last.content.last()) {
            Some(Block::Text { text, .. }) => text.as_str(),
            _ => "",
        };

        let summary = last.contains("inside <summary></summary> tags");

        if !summary && one_of(&self.overflowing) {
            return Err(ProviderError::Overflow("too long".to_string()));
        }

        let text = format!(
            "{} {} heard {} messages, last: {last}",
            params.model,
            params.options.map(Value::to_string).unwrap_or_default(),
            params.messages.len()
        );

        let text = if summary {
            format!(
                "Here: <summary> {} messages </summary>",
                params.messages.len()
            )
        } else {
            text
        };

        on_piece(Piece::Text(&text));

        Ok(Completion {
            content: vec![Block::text(text)],
            stop: Stop::End,
            usage: self.usage.lock().unwrap().unwrap_or(Usage {
                input: 10,
                output: 5,
                cache_read: 0,
                cache_write: 0,
                context: None,
            }),
            context_window: Some(200_000),
        })
    }
}

#[async_trait]
impl Source for Canned {
    async fn describe(&self) -> Result<Description, ProviderError> {
        Ok(Description {
            model: Some(Choice {
                values: "models".to_string(),
                ..Choice::default()
            }),
            options: vec![
                Choice {
                    name: "effort".to_string(),
                    accepted: vec!["low".to_string(), "high".to_string()],
                    ..Choice::default()
                },
                Choice {
                    name: "budget".to_string(),
                    kind: "number".to_string(),
                    description: "tokens to think with".to_string(),
                    ..Choice::default()
                },
            ],
            ..Description::default()
        })
    }

    fn in_force(&self) -> Option<Value> {
        None
    }

    async fn list(&self, name: &str) -> Result<Vec<Listing>, ProviderError> {
        assert_eq!(name, "models");

        Ok(["small", "big"]
            .map(|model| Listing {
                value: model.to_string(),
                label: model.to_uppercase(),
                ..Listing::default()
            })
            .to_vec())
    }

    async fn invoke(
        &self,
        name: &str,
        params: Option<&RawValue>,
        dialog: Arc<dyn Dialog>,
    ) -> Result<Box<RawValue>, ProviderError> {
        if name != "login" {
            return Err(ProviderError::Failed(format!("no function {name}")));
        }

        dialog.say("go there");

        let code = dialog
            .ask("Code?", true)
            .await
            .map_err(ProviderError::Failed)?;

        Ok(to_raw_value(&json!({"code": code, "given": params})).unwrap())
    }

    async fn close(&self) {}
}

/// Two providers, which are the same one under two names.
struct Two {
    provider: Arc<Canned>,
    /// What is set for the first.
    set: Mutex<Set>,
}

/// The provider as it is when something is set for it: it describes a field
/// of its configuration, and does not start when that is `nowhere`.
struct Configured {
    provider: Arc<Canned>,
    config: Value,
}

#[async_trait]
impl Provider for Configured {
    async fn complete(
        &self,
        params: CompleteParams<'_>,
        on_piece: &mut OnPiece<'_>,
    ) -> Result<Completion, ProviderError> {
        self.provider.complete(params, on_piece).await
    }
}

#[async_trait]
impl Source for Configured {
    async fn describe(&self) -> Result<Description, ProviderError> {
        if self.config["base_url"] == "nowhere" {
            return Err(ProviderError::Failed("nobody is there".to_string()));
        }

        Ok(Description {
            fields: vec![Choice {
                name: "base_url".to_string(),
                kind: "string".to_string(),
                description: "where it listens".to_string(),
                ..Choice::default()
            }],
            functions: vec![Function {
                name: "login".to_string(),
                description: "Sign in".to_string(),
                ..Function::default()
            }],
            ..self.provider.describe().await?
        })
    }

    fn in_force(&self) -> Option<Value> {
        let mut in_force = json!({"base_url": "http://default", "timeout": 30});

        for (name, value) in self.config.as_object().unwrap() {
            in_force[name] = value.clone();
        }

        Some(in_force)
    }

    async fn list(&self, name: &str) -> Result<Vec<Listing>, ProviderError> {
        self.provider.list(name).await
    }

    async fn invoke(
        &self,
        name: &str,
        params: Option<&RawValue>,
        dialog: Arc<dyn Dialog>,
    ) -> Result<Box<RawValue>, ProviderError> {
        self.provider.invoke(name, params, dialog).await
    }

    async fn close(&self) {}
}

impl Two {
    fn changed(&self, changes: &[Change]) -> Set {
        let mut set = self.set.lock().unwrap().clone();

        for change in changes {
            match change {
                Change::Model(model) => set.model = model.clone().unwrap_or_default(),

                Change::Field(name, value) => {
                    let mut own = set.own.take().unwrap_or_else(|| json!({}));

                    match value {
                        Some(value) => own[name] = value.clone(),
                        None => drop(own.as_object_mut().unwrap().shift_remove(name)),
                    }

                    set.config = Some(own.clone());
                    set.own = Some(own);
                }

                Change::Register { .. } => {}
            }
        }

        set
    }
}

impl Configuration for Two {
    fn providers(&self) -> Result<Vec<(String, String)>, String> {
        Ok(["canned", "other"]
            .map(|name| (name.to_string(), format!("/bin/{name}")))
            .to_vec())
    }

    fn provider(&self, name: &str) -> Result<Set, String> {
        match name {
            "canned" => Ok(self.set.lock().unwrap().clone()),
            "other" => Ok(Set::default()),
            _ => Err(format!("there is no provider {name}")),
        }
    }

    fn connect(
        &self,
        name: &str,
        changes: &[Change],
        _diagnostics: Diagnostics,
    ) -> Result<Arc<dyn Source>, String> {
        let set = match changes {
            [Change::Register { command, .. }] if command[0] == "/bin/none" => {
                return Err("there is no such program".to_string());
            }
            [] => self.provider(name)?,
            changes => self.changed(changes),
        };

        Ok(match set.config {
            Some(config) if set.own.is_some() => Arc::new(Configured {
                provider: self.provider.clone(),
                config,
            }),
            _ => self.provider.clone(),
        })
    }

    fn keep(&self, _name: &str, changes: &[Change]) -> Result<(), String> {
        let changed = self.changed(changes);

        *self.set.lock().unwrap() = changed;

        Ok(())
    }

    fn remove(&self, name: &str) -> Result<String, String> {
        Ok(format!("removed {name}"))
    }

    fn limits(&self) -> Result<Limits, String> {
        Ok(Limits::default())
    }

    fn set(&self, name: &str, value: &str) -> Result<String, String> {
        Ok(format!("{name} = {value}"))
    }

    fn settings(&self) -> Result<Vec<Listing>, String> {
        Ok(vec![Listing {
            value: "max_turns=".to_string(),
            ..Listing::default()
        }])
    }

    fn shown(&self) -> Result<Vec<Section>, String> {
        Ok(vec![Section {
            title: "providers".to_string(),
            rows: vec![
                Row::new("canned", "", "/bin/canned"),
                Row::of("base_url", &json!("http://here"), "config.yaml").nested(),
            ],
        }])
    }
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

    /// Calls a function of the host, and returns its answer or its error.
    async fn call(&mut self, id: i64, name: &str, params: Value) -> Result<Value, String> {
        let (answer, _) = self
            .ask(
                id,
                "invoke",
                json!({"target": "host", "name": name, "params": params}),
            )
            .await;

        match answer["error"]["message"].as_str() {
            Some(why) => Err(why.to_string()),
            None => Ok(answer["result"].clone()),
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
    start_configured(settings, held, None).await
}

/// Starts a harness whose provider is configured with `config`.
async fn start_configured(settings: Settings, held: usize, config: Option<Value>) -> FrontEnd {
    let set = Set {
        model: "small".to_string(),
        config,
        ..Set::default()
    };

    start_set(settings, held, set).await
}

/// Starts a harness with what is set for its provider.
async fn start_set(settings: Settings, held: usize, set: Set) -> FrontEnd {
    let (to_host, host_reads) = tokio::io::duplex(1 << 16);
    let (host_writes, from_host) = tokio::io::duplex(1 << 16);

    let provider = Arc::new(Canned {
        held: AtomicUsize::new(held),
        ..Canned::default()
    });

    let chosen = Arc::new(Two {
        provider: provider.clone(),
        set: Mutex::new(set),
    });

    let stop = CancellationToken::new();

    let served = tokio::spawn(serve(
        host_reads,
        host_writes,
        settings,
        stop.clone(),
        chosen,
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
    assert_eq!(
        front.hello["functions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|function| function["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "config",
            "system-set",
            "system-values",
            "processes",
            "quit",
            "status",
            "skills",
            "branch",
            "branch-points",
            "rename",
            "use",
            "session-set",
            "session-values",
            "compact",
            "providers",
            "provider-models",
            "provider-show",
            "provider-set",
            "provider-values",
            "provider-add",
            "provider-rm",
            "extensions",
            "extension-show",
            "extension-set",
            "extension-values",
            "extension-add",
            "extension-rm"
        ]
    );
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
    assert_eq!(events.len(), 3);
    assert_eq!(events[0]["type"], "context");
    assert_eq!(events[0]["sections"], json!(["environment"]));
    assert!(
        events
            .iter()
            .all(|event| event["run"] == 2 && event["session"] == id.as_str())
    );

    assert_eq!(
        texts(&events, "text")[0],
        "small {\"effort\":\"low\",\"verbose\":true} heard 1 messages, last: say hi\nplease\n\n[file given: notes.txt]"
    );

    assert_eq!(events[2]["type"], "turn");
    assert_eq!(
        kinds(data.path(), &id),
        ["system", "context", "user", "assistant", "done"]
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
    assert_eq!(types, ["context", "objective", "text", "turn", "ended"]);
    assert_eq!(told[1]["files"], json!(["notes.txt"]));
    assert_eq!(told[2]["text"], events[1]["text"]);
    assert_eq!(told[4]["status"], "done");

    let (asked, _) = front.ask(4, "recall", json!({})).await;

    assert_eq!(asked["result"], json!({"asked": ["say hi\nplease"]}));

    // While this harness lives the session is its own.
    let taken = serve(
        tokio::io::empty(),
        tokio::io::sink(),
        settings(data.path(), Some(&id), ""),
        CancellationToken::new(),
        Arc::new(Two {
            provider: Arc::default(),
            set: Mutex::default(),
        }),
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

    assert_eq!(history["result"]["events"].as_array().unwrap().len(), 5);

    let (answer, events) = front.ask(2, "run", json!({"objective": "and again"})).await;

    assert_eq!(
        answer["result"],
        json!({"status": "done", "session": id.as_str()})
    );
    assert!(texts(&events, "text")[0].contains("heard 3 messages, last: and again"));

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
    assert_eq!(
        kinds(data.path(), &id),
        ["system", "context", "user", "cancelled"]
    );

    let (answer, events) = front.ask(3, "run", json!({"resume": true})).await;

    assert_eq!(answer["result"]["status"], "done");
    assert!(texts(&events, "text")[0].contains("last: [harness] The run was interrupted"));

    assert_eq!(
        kinds(data.path(), &id),
        [
            "system",
            "context",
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
        "no model is chosen; choose one for the session with use, or give the run one with model"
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
        texts(&events, "text")[0]
            .starts_with("big {\"effort\":\"high\",\"verbose\":true} heard 1 messages")
    );

    // The answer is kept with what it was asked with.
    let entries = Store::new(data.path()).entries(&id).unwrap();

    let rumbo_session::Record::Assistant(answer) = &entries[3].record else {
        panic!("the fourth entry is not the answer");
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
        described["result"]["offers"]["options"][0],
        json!({"name": "effort", "enum": ["low", "high"]})
    );

    // What a run chose was for itself, and not for its session.
    let info = Store::new(data.path()).session(&id).unwrap();

    assert_eq!(
        (info.model.as_str(), info.options),
        ("", Some(json!({"effort": "low", "verbose": true})))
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
        texts(&events, "text")[0]
            .contains("heard 3 messages, last: in English\n\n[file given: a.png]")
    );

    assert_eq!(
        kinds(data.path(), &id),
        [
            "system",
            "context",
            "user",
            "assistant",
            "steer",
            "assistant",
            "done"
        ]
    );

    let (history, _) = front.ask(4, "history", json!({})).await;

    let steer = &history["result"]["events"][4];

    assert_eq!(steer["type"], "steer");
    assert_eq!(steer["text"], "in English");
    assert_eq!(steer["files"], json!(["a.png"]));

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

    let chosen = Settings {
        options: Some(json!({"verbose": true})),
        ..settings(data.path(), None, "small")
    };

    // Of its configuration the provider describes only effort as an
    // option, so the rest does not go with a request.
    let config = json!({"effort": "medium", "base_url": "http://localhost"});
    let mut front = start_configured(chosen, 0, Some(config)).await;

    let (described, _) = front.ask(1, "describe", json!({})).await;

    assert_eq!(
        described["result"]["options"],
        json!({"effort": "medium", "verbose": true})
    );

    let (answer, events) = front.ask(2, "run", json!({"objective": "go"})).await;
    let id = answer["result"]["session"].as_str().unwrap().to_string();

    assert!(
        texts(&events, "text")[0]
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
        texts(&events, "text")[0].starts_with("small {\"effort\":\"high\",\"verbose\":true} heard")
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
        ["system", "context", "user", "cancelled"]
    );
}

#[tokio::test]
async fn a_session_keeps_the_provider_and_the_options_a_person_chooses() {
    let data = tempfile::tempdir().unwrap();

    let new = Settings {
        options: None,
        ..settings(data.path(), None, "small")
    };

    let config = json!({"effort": "low", "api_key": "hidden"});
    let mut front = start_configured(new, 0, Some(config.clone())).await;

    // What is chosen before there is a session is for the one to come.
    let set = front
        .call(1, "session-set", json!({"change": "effort=high"}))
        .await
        .unwrap();

    assert_eq!(
        set["text"],
        "effort = high\nkept for the session the next task starts"
    );

    let listed = front.call(2, "session-values", json!({})).await.unwrap();

    assert_eq!(
        listed["values"],
        json!([
            {"value": "effort=", "description": "empty: gives it back"},
            {"value": "effort=low"},
            {"value": "effort=high", "description": "in force"},
            {"value": "budget=", "description": "tokens to think with"},
        ])
    );

    for (change, why) in [
        (
            "effrot=high",
            "canned has no option \"effrot\"; it has: effort, budget",
        ),
        (
            "budget=",
            "the option budget is not chosen in the session, so there is nothing to give back",
        ),
        (
            "high",
            "a change is name=value, such as effort=high, got \"high\"",
        ),
    ] {
        assert_eq!(
            front
                .call(3, "session-set", json!({"change": change}))
                .await,
            Err(why.to_string())
        );
    }

    let (answer, events) = front.ask(4, "run", json!({"objective": "go"})).await;
    let id = answer["result"]["session"].as_str().unwrap().to_string();

    assert!(texts(&events, "text")[0].starts_with("small {\"effort\":\"high\"} heard 1 messages"));

    let kept = || {
        let info = Store::new(data.path()).session(&id).unwrap();

        (info.provider, info.model, info.options)
    };

    let used = |provider: &str, model: &str, options: Option<Value>| {
        (provider.to_string(), model.to_string(), options)
    };

    assert_eq!(
        kept(),
        used("canned", "small", Some(json!({"effort": "high"})))
    );

    // Another model of the same provider leaves the options; another
    // provider does not take them.
    let same = front
        .call(5, "use", json!({"provider": "canned", "model": "big"}))
        .await
        .unwrap();

    assert_eq!(same["text"], "this session now uses canned/big");
    assert_eq!(same["state"]["model"], "big");
    assert_eq!(
        kept(),
        used("canned", "big", Some(json!({"effort": "high"})))
    );

    let moved = front
        .call(6, "use", json!({"provider": "other", "model": "big"}))
        .await
        .unwrap();

    assert_eq!(
        moved["text"],
        "this session now uses other/big; the options chosen in it, {\"effort\":\"high\"}, \
         were for another provider and are dropped"
    );
    assert_eq!(moved["state"]["provider"], "other");
    assert_eq!(kept(), used("other", "big", None));

    assert_eq!(
        front
            .call(7, "use", json!({"provider": "nope", "model": "big"}))
            .await,
        Err("there is no provider nope".to_string())
    );

    // The conversation goes on with it, and so does the next harness.
    let (_, events) = front.ask(8, "run", json!({"objective": "again"})).await;

    assert!(texts(&events, "text")[0].starts_with("big  heard 3 messages"));

    front.close().await;

    let continued = Settings {
        provider: "other".to_string(),
        options: None,
        ..settings(data.path(), Some(&id), "")
    };

    let front = start(continued.clone(), 0).await;

    assert_eq!(front.hello["model"], "big");

    front.close().await;

    // What a start chooses is kept only when it says so.
    for keep in [false, true] {
        let chosen = Settings {
            model: "small".to_string(),
            keep,
            ..continued.clone()
        };

        start(chosen, 0).await.close().await;

        let model = if keep { "small" } else { "big" };

        assert_eq!(kept(), used("other", model, None));
    }
}

#[tokio::test]
async fn a_session_says_how_it_is_and_takes_a_title() {
    let data = tempfile::tempdir().unwrap();

    let new = Settings {
        options: None,
        ..settings(data.path(), None, "small")
    };

    let config = json!({"effort": "low", "api_key": "hidden"});
    let mut front = start_configured(new, 0, Some(config)).await;
    let dir = data.path().join("work").display().to_string();

    // The values a provider is configured with are not shown: one can be a
    // secret.
    let status = front.call(1, "status", Value::Null).await.unwrap();

    assert_eq!(
        status["text"],
        format!(
            "provider: canned\nmodel: small\noptions chosen in the session: none\n\
             set in the configuration of canned: effort, api_key\ndirectory: {dir}\n\
             session: none yet; the next task starts one"
        )
    );

    assert!(
        front
            .call(2, "rename", json!({"title": "mine"}))
            .await
            .unwrap_err()
            .starts_with("this session has no task yet")
    );

    let (answer, _) = front.ask(3, "run", json!({"objective": "go"})).await;
    let id = answer["result"]["session"].as_str().unwrap().to_string();

    let named = front
        .call(4, "rename", json!({"title": " the flaky\n test "}))
        .await
        .unwrap();

    assert_eq!(
        named["text"],
        format!("session {id} is now \"the flaky test\"")
    );
    assert_eq!(named["state"]["title"], "the flaky test");
    assert_eq!(
        Store::new(data.path()).session(&id).unwrap().title,
        "the flaky test"
    );

    assert_eq!(
        front.call(5, "rename", json!({})).await,
        Err("rename needs title".to_string())
    );
    assert_eq!(
        front.call(6, "rename", json!({"title": 3})).await,
        Err("the parameters of rename are an object of text values".to_string())
    );

    let status = front.call(7, "status", json!({})).await.unwrap();
    let said = status["text"].as_str().unwrap();

    assert!(
        said.ends_with(&format!(
            "session: {id} (the flaky test)\ncontext: 15 tokens of 200000, 0%; summarized at 160000\n\
             spent: 1 requests, 10 input tokens, 0 read from cache, 5 output\n\
             from the cache: 0% of all input"
        )),
        "{said}"
    );

    front.close().await;
}

/// The text of every event of a kind.
fn texts(events: &[Value], kind: &str) -> Vec<String> {
    events
        .iter()
        .filter(|event| event["type"] == kind)
        .map(|event| event["text"].as_str().unwrap().to_string())
        .collect()
}

// A request for which the model was asked several times costs each of them,
// and leaves a conversation no larger for it.
#[tokio::test]
async fn what_a_request_costs_is_not_what_the_conversation_takes() {
    let data = tempfile::tempdir().unwrap();
    let mut front = start(settings(data.path(), None, "small"), 0).await;

    *front.provider.usage.lock().unwrap() = Some(Usage {
        input: 1_000,
        output: 1_000,
        cache_read: 400_000,
        cache_write: 60_000,
        context: Some(50_000),
    });

    front.ask(1, "run", json!({"objective": "go"})).await;

    // This one reads less than all those read together, which is no miss.
    *front.provider.usage.lock().unwrap() = Some(Usage {
        input: 100,
        cache_read: 50_000,
        ..Usage::default()
    });

    let (_, events) = front.ask(2, "run", json!({"objective": "go on"})).await;

    assert!(texts(&events, "log").is_empty(), "{events:?}");

    let (history, _) = front.ask(3, "history", json!({})).await;
    let told = history["result"]["events"].as_array().unwrap();

    let contexts: Vec<&Value> = told
        .iter()
        .filter(|event| event["type"] == "turn")
        .map(|event| &event["context"])
        .collect();

    assert_eq!(contexts, [50_000, 50_100]);

    front.close().await;
}

#[tokio::test]
async fn a_conversation_that_fills_the_context_is_replaced_by_a_summary() {
    let data = tempfile::tempdir().unwrap();
    let mut front = start(settings(data.path(), None, "small"), 0).await;

    *front.provider.usage.lock().unwrap() = Some(Usage {
        input: 1_000,
        output: 1_000,
        cache_read: 100_000,
        cache_write: 60_000,
        context: None,
    });

    front.ask(1, "run", json!({"objective": "go"})).await;

    let (answer, events) = front.ask(2, "run", json!({"objective": "go on"})).await;
    let id = answer["result"]["session"].as_str().unwrap().to_string();

    assert_eq!(answer["result"]["status"], "done");

    // The summary misses what the first request wrote in the cache, and the
    // request after it starts over, so it misses nothing.
    assert_eq!(
        texts(&events, "log"),
        [
            "the context reached 162000 tokens, over the limit of 160000; summarizing the conversation to free it",
            "cache miss: the provider read 100000 of the 160000 tokens the previous request left in its cache; the other 60000 counted as new input",
        ]
    );

    let turns: Vec<&Value> = events
        .iter()
        .filter(|event| event["type"] == "turn")
        .collect();

    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].get("context"), None);
    assert_eq!(turns[0]["run"], 2);
    assert_eq!(turns[1]["context"], 162_000);

    let heard = texts(&events, "text");

    assert_eq!(heard.len(), 1);
    assert!(heard[0].contains("heard 1 messages"), "{heard:?}");
    assert!(
        heard[0].contains("<summary>\n3 messages\n</summary>\n\nThe objective is still:\ngo on\n"),
        "{heard:?}"
    );

    assert_eq!(
        kinds(data.path(), &id),
        [
            "system",
            "context",
            "user",
            "assistant",
            "done",
            "user",
            "compaction",
            "assistant",
            "done"
        ]
    );

    // The history tells the same: the summary, and what it missed.
    let (history, _) = front.ask(3, "history", json!({})).await;
    let told = texts(history["result"]["events"].as_array().unwrap(), "log");

    assert_eq!(told.len(), 2);
    assert!(told[1].starts_with("cache miss"));

    front.close().await;
}

#[tokio::test]
async fn a_request_that_does_not_fit_is_sent_again_after_a_summary() {
    let data = tempfile::tempdir().unwrap();
    let mut front = start(settings(data.path(), None, "small"), 0).await;

    front.ask(1, "run", json!({"objective": "go"})).await;
    front.provider.overflowing.store(1, Ordering::SeqCst);

    let (answer, events) = front.ask(2, "run", json!({"objective": "go on"})).await;

    assert_eq!(answer["result"]["status"], "done");
    assert!(texts(&events, "log")[0].starts_with("the request did not fit"));

    // The last step is left out of the summary, and the model is told so.
    let heard = &texts(&events, "text")[0];

    assert!(
        heard.contains("<summary>\n1 messages\n</summary>"),
        "{heard}"
    );
    assert!(
        heard.contains("The last step is not in the summary"),
        "{heard}"
    );

    // The request for the summary can be rebuilt as it was sent: what came
    // before the step, and the question, with nothing of the step.
    let id = answer["result"]["session"].as_str().unwrap();
    let store = Store::new(data.path());
    let sent = request(&store.entries(id).unwrap(), Some(2)).unwrap();
    let params: Value = serde_json::from_str(&sent.params).unwrap();
    let messages = params["messages"].as_array().unwrap();

    assert!(sent.kept_limit);
    assert_eq!(messages.len(), 1);
    assert!(
        !messages[0].to_string().contains("go on"),
        "{}",
        messages[0]
    );
    assert!(
        messages[0]
            .to_string()
            .contains("Summarize this conversation"),
        "{}",
        messages[0]
    );

    // What does not fit even then ends the run, which says why.
    front.provider.overflowing.store(2, Ordering::SeqCst);

    let (answer, _) = front.ask(3, "run", json!({"objective": "more"})).await;

    assert_eq!(answer["result"]["status"], "failed");

    front.close().await;

    // So does what does not fit from the start.
    let mut front = start(settings(data.path(), None, "small"), 0).await;

    front.provider.overflowing.store(1, Ordering::SeqCst);

    let (answer, _) = front.ask(1, "run", json!({"objective": "go"})).await;

    assert!(
        answer["result"]["error"]
            .as_str()
            .unwrap()
            .starts_with("the request does not fit in the model's context even at its start")
    );

    front.close().await;
}

#[tokio::test]
async fn the_model_is_told_of_the_guides_and_the_skills_once() {
    let data = tempfile::tempdir().unwrap();
    let work = data.path().join("work");
    let skill = data.path().join("user").join("skills").join("review");

    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(work.join("AGENTS.md"), "Use tabs.").unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\ndescription: How to review\n---\n",
    )
    .unwrap();

    let with_user = Settings {
        user: Some(data.path().join("user")),
        ..settings(data.path(), None, "small")
    };

    let mut front = start(with_user, 0).await;
    let shown = front.call(1, "skills", json!({})).await.unwrap();

    assert!(
        shown["text"]
            .as_str()
            .unwrap()
            .starts_with("the model is told of these skills:\n  review: How to review\n")
    );

    let sections = |events: &[Value]| -> Vec<Value> {
        events
            .iter()
            .filter(|event| event["type"] == "context")
            .map(|event| event["sections"].clone())
            .collect()
    };

    let (answer, events) = front.ask(2, "run", json!({"objective": "go"})).await;
    let id = answer["result"]["session"].as_str().unwrap().to_string();

    assert_eq!(
        sections(&events),
        [json!(["environment", "instructions", "skills"])]
    );

    let state = Store::new(data.path()).entries(&id).unwrap();
    let state = rumbo_session::build(&state);

    assert!(state.sections[1].text.ends_with("AGENTS.md]\nUse tabs."));
    assert!(state.sections[2].text.contains("\nreview: How to review"));

    // What stays as it was is not told again, and what is gone is.
    let (_, events) = front.ask(3, "run", json!({"objective": "go on"})).await;

    assert!(sections(&events).is_empty());

    std::fs::remove_file(work.join("AGENTS.md")).unwrap();

    let (_, events) = front.ask(4, "run", json!({"objective": "more"})).await;

    assert_eq!(sections(&events), [json!(["instructions"])]);

    front.close().await;
}

#[tokio::test]
async fn a_person_has_the_conversation_summarized_when_no_run_works() {
    let data = tempfile::tempdir().unwrap();
    let mut front = start(settings(data.path(), None, "small"), 0).await;

    assert_eq!(
        front.call(1, "compact", json!({})).await,
        Err("there is no session to compact yet".to_string())
    );

    let (answer, _) = front.ask(2, "run", json!({"objective": "go"})).await;
    let id = answer["result"]["session"].as_str().unwrap().to_string();

    // While it is written no run starts, and it can be given up.
    front.provider.held.store(2, Ordering::SeqCst);
    front
        .send(json!({"id": 3, "method": "invoke", "params": {"target": "host", "name": "compact"}}))
        .await;
    soon(front.provider.asked.notified()).await;

    let (refused, _) = front.ask(4, "run", json!({"objective": "go on"})).await;

    assert_eq!(
        refused["error"]["message"],
        "the session is busy with a compaction; send the task when that ends"
    );

    front
        .send(json!({"method": "cancel", "params": {"invoke": 3}}))
        .await;

    let (given_up, _) = front.until(3).await;

    assert_eq!(given_up["error"]["message"], "cancelled before it finished");

    // Nor is it written while a run works.
    front
        .send(json!({"id": 5, "method": "run", "params": {"objective": "go on"}}))
        .await;
    soon(front.provider.asked.notified()).await;

    assert_eq!(
        front.call(6, "compact", json!({})).await,
        Err("the session is busy with a run; compact it when that ends".to_string())
    );

    front.provider.go.notify_one();
    front.until(5).await;

    let params = json!({"target": "host", "name": "compact"});
    let (answer, events) = front.ask(7, "invoke", params).await;

    assert_eq!(
        answer["result"]["text"],
        "the conversation, 15 tokens, was replaced by a summary"
    );
    assert_eq!(events.len(), 1);
    assert_eq!(
        (&events[0]["type"], &events[0]["session"]),
        (&json!("turn"), &json!(id))
    );
    assert_eq!(events[0].get("run"), None);

    // The next task goes on from the summary.
    let (_, events) = front.ask(8, "run", json!({"objective": "more"})).await;

    assert!(texts(&events, "text")[0].contains("heard 1 messages, last: more"));

    front.close().await;
}

#[tokio::test]
async fn a_session_is_branched_before_a_message_also_while_a_run_works() {
    let data = tempfile::tempdir().unwrap();
    let mut front = start(settings(data.path(), None, "small"), 0).await;

    assert_eq!(
        front.call(1, "branch", json!({})).await,
        Err("there is no session to branch yet".to_string())
    );

    for (id, objective) in [(2, "first\nof two"), (3, "second")] {
        front.ask(id, "run", json!({"objective": objective})).await;
    }

    let points = front.call(4, "branch-points", json!({})).await.unwrap();

    assert_eq!(
        points["values"],
        json!([{"value": "1", "label": "first"}, {"value": "2", "label": "second"}])
    );

    let id = points["state"]["session"].as_str().unwrap().to_string();
    let whole = front.call(5, "branch", json!({})).await.unwrap();
    let branch = whole["values"][0]["value"].as_str().unwrap();

    assert_eq!(whole["values"][0]["label"], "Branch first");
    assert_eq!(kinds(data.path(), branch), kinds(data.path(), &id));

    // The host stays in its session.
    assert_eq!(whole["state"]["session"], id.as_str());

    // While a run works the session can be branched only from before it.
    front.provider.held.store(1, Ordering::SeqCst);
    front
        .send(json!({"id": 6, "method": "run", "params": {"objective": "third"}}))
        .await;

    soon(front.provider.asked.notified()).await;

    assert_eq!(
        front.call(7, "branch", json!({})).await,
        Err(
            "a run is in progress; branch from before one of your messages, or once it ends"
                .to_string()
        )
    );

    let before = front
        .call(8, "branch", json!({"point": "2"}))
        .await
        .unwrap();

    let branch = before["values"][0]["value"].as_str().unwrap();

    assert_eq!(
        kinds(data.path(), branch),
        ["system", "context", "user", "assistant", "done"]
    );
    assert!(
        before["text"]
            .as_str()
            .unwrap()
            .ends_with("your message was:\nsecond")
    );

    for point in ["0", "4", "two"] {
        assert_eq!(
            front.call(9, "branch", json!({"point": point})).await,
            Err(format!(
                "there is no message {point} of yours in this session, which has 3"
            ))
        );
    }

    // A change is for the runs after the one in progress.
    let changed = front
        .call(10, "use", json!({"provider": "other", "model": "big"}))
        .await
        .unwrap();

    assert!(
        changed["text"]
            .as_str()
            .unwrap()
            .ends_with("; the run in progress keeps what it started with")
    );

    front.provider.go.notify_one();

    let (answer, events) = front.until(6).await;

    assert_eq!(answer["result"]["status"], "done");
    assert!(texts(&events, "text")[0].starts_with("small "));

    // Once it ended the session can be branched as it is.
    assert!(front.call(11, "branch", json!({})).await.is_ok());

    front.close().await;
}

#[tokio::test]
async fn the_providers_and_their_models_are_listed_to_choose_from() {
    let data = tempfile::tempdir().unwrap();
    let mut front = start(settings(data.path(), None, "big"), 0).await;

    let providers = front.call(1, "providers", json!({})).await.unwrap();

    assert_eq!(
        providers["values"],
        json!([
            {"value": "canned", "description": "/bin/canned"},
            {"value": "other", "description": "/bin/other"},
        ])
    );

    let models = front.call(2, "provider-models", json!({})).await.unwrap();

    assert_eq!(models["text"], "the models canned offers:");
    assert_eq!(
        models["values"],
        json!([
            {"value": "small", "label": "SMALL", "description": "the one canned starts with"},
            {"value": "big", "label": "BIG", "description": "in use in this session"},
        ])
    );

    // Those of another are asked for without changing to it.
    let models = front
        .call(3, "provider-models", json!({"provider": "other"}))
        .await
        .unwrap();

    assert_eq!(models["values"][1], json!({"value": "big", "label": "BIG"}));
    assert_eq!(models["state"]["provider"], "canned");

    assert_eq!(
        front
            .call(4, "provider-models", json!({"provider": "nope"}))
            .await,
        Err("there is no provider nope".to_string())
    );

    assert_eq!(
        front.call(5, "dance", json!({})).await,
        Err("the host has no function dance".to_string())
    );

    front.close().await;
}

#[tokio::test]
async fn what_is_set_for_a_provider_is_shown_tried_and_kept() {
    let data = tempfile::tempdir().unwrap();

    let set = Set {
        started: "/bin/canned, from the plugin team".to_string(),
        model: "small".to_string(),
        config: Some(json!({"base_url": "http://here", "region": "eu"})),
        own: Some(json!({"base_url": "http://here"})),
        origin: Some("plugin team".to_string()),
    };

    let mut front = start_set(settings(data.path(), None, "big"), 0, set).await;
    let shown = front.call(1, "provider-show", json!({})).await.unwrap();

    assert_eq!(
        shown["text"],
        "canned: /bin/canned, from the plugin team\n\
         model = big  (session)\n    \
         the model; the one set for canned is what a new session that uses it starts with\n\
         base_url = http://here  (config.yaml)\n    where it listens\n\
         region = eu  (plugin team)\n\
         timeout = 30  (default)\n\
         effort = low  (session)\n    an option, which a session can choose for itself.\n    \
         values: low, high\n\
         budget = (not set)\n    \
         an option, which a session can choose for itself. tokens to think with\n\n\
         functions:\n    login: Sign in"
    );

    let values = front
        .call(2, "provider-values", json!({"provider": "canned"}))
        .await
        .unwrap();

    assert_eq!(
        values["values"],
        json!([
            {"value": "model=", "description": "empty: takes it out"},
            {"value": "model=small", "label": "SMALL", "description": "in force"},
            {"value": "model=big", "label": "BIG"},
            {"value": "base_url=", "description":
                "in force: http://here; empty gives it back; where it listens"},
            {"value": "effort=low"},
            {"value": "effort=high"},
            {"value": "budget=", "description": "tokens to think with"},
        ])
    );

    let mut id = 2;

    // What cannot be used says why, and nothing of it is kept.
    for (change, why) in [
        (
            "high",
            "a change is name=value, such as effort=high, got \"high\"",
        ),
        (
            "bse_url=x",
            "canned has no setting \"bse_url\"; its settings are model, base_url, effort, \
             budget, region, timeout",
        ),
        ("budget=many", "budget is a number, got \"many\""),
        ("timeout=soon", "timeout is a number, got \"soon\""),
        (
            "base_url=nowhere",
            "canned did not start with that, so nothing was changed: nobody is there",
        ),
        (
            "region=",
            "region is not set for canned in config.yaml, so there is nothing to give back; eu \
             comes from plugin team, and setting it changes that",
        ),
    ] {
        id += 1;

        assert_eq!(
            front
                .call(
                    id,
                    "provider-set",
                    json!({"provider": "canned", "change": change})
                )
                .await,
            Err(why.to_string())
        );
    }

    for (change, said) in [
        ("budget=300", "budget = 300"),
        (
            "model=big",
            "model = big; a new session that uses canned starts with it",
        ),
        ("base_url=", "base_url: given back to its default"),
    ] {
        id += 1;

        let answer = front
            .call(
                id,
                "provider-set",
                json!({"provider": "canned", "change": change}),
            )
            .await
            .unwrap();

        assert_eq!(
            answer["text"],
            format!("{said}\nkept in config.yaml; it applies to the runs that start from now on")
        );
    }

    // The next run takes what was kept, under what the session chose.
    let (answer, events) = front.ask(50, "run", json!({"objective": "go"})).await;

    assert_eq!(answer["result"]["status"], "done");
    assert_eq!(
        texts(&events, "text")[0],
        "big {\"budget\":300,\"effort\":\"low\",\"verbose\":true} heard 1 messages, last: go"
    );

    front.close().await;
}

#[tokio::test]
async fn a_provider_is_registered_once_it_starts_and_removed_once_it_is_not_in_use() {
    let data = tempfile::tempdir().unwrap();
    let mut front = start(settings(data.path(), None, "big"), 0).await;

    let removal = front.hello["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|function| function["name"] == "provider-rm")
        .unwrap();

    assert!(removal["confirm"].is_string());

    let added = front
        .call(
            1,
            "provider-add",
            json!({"name": "new", "command": "/bin/new  --fast"}),
        )
        .await
        .unwrap();

    assert!(
        added["text"]
            .as_str()
            .unwrap()
            .starts_with("registered the provider new")
    );

    assert_eq!(
        front
            .call(
                2,
                "provider-add",
                json!({"name": "new", "command": "/bin/none"})
            )
            .await,
        Err("the provider new was not registered: there is no such program".to_string())
    );

    assert_eq!(
        front
            .call(3, "provider-rm", json!({"provider": "canned"}))
            .await,
        Err("canned is the provider in use; change to another one first".to_string())
    );

    let removed = front
        .call(4, "provider-rm", json!({"provider": "other"}))
        .await
        .unwrap();

    assert_eq!(removed["text"], "removed other");

    front.close().await;
}

#[tokio::test]
async fn the_functions_of_the_provider_are_called_and_talk_with_the_person() {
    let data = tempfile::tempdir().unwrap();
    let mut front = start(settings(data.path(), None, "small"), 0).await;

    front
        .send(json!({"id": 3, "method": "invoke", "params": {"name": "login", "params": {"how": "code"}}}))
        .await;

    assert_eq!(
        front.next().await.unwrap()["params"],
        json!({"type": "text", "invoke": 3, "text": "go there"})
    );

    let asked = front.next().await.unwrap();

    assert_eq!(
        asked["params"],
        json!({"invoke": 3, "text": "Code?", "secret": true})
    );

    front
        .send(json!({"id": asked["id"], "result": {"text": "4711"}}))
        .await;

    let (answer, _) = front.until(3).await;

    assert_eq!(
        answer["result"],
        json!({"code": "4711", "given": {"how": "code"}})
    );

    let (answer, _) = front.ask(4, "invoke", json!({"name": "dance"})).await;

    assert_eq!(answer["error"]["message"], "no function dance");

    let params = json!({"target": "extension", "extension": "notes", "name": "forget"});
    let (answer, _) = front.ask(5, "invoke", params).await;

    assert_eq!(
        answer["error"]["message"],
        "the extension notes is no longer registered, so its tools are gone"
    );

    front.close().await;
}

#[tokio::test]
async fn what_is_chosen_is_shown_with_the_session_first() {
    let data = tempfile::tempdir().unwrap();
    let mut front = start(settings(data.path(), None, "big"), 0).await;
    let shown = front.call(1, "config", json!({})).await.unwrap();

    assert_eq!(
        shown["text"],
        [
            "this session, which is new",
            "  provider    canned       session",
            "  model       big          session",
            "  effort      low          session",
            "  verbose     true         session",
            "",
            "providers",
            "  canned                   /bin/canned",
            "    base_url  http://here  config.yaml",
            "",
            "what is not listed is the program's own default, which provider-show says",
        ]
        .join("\n")
    );

    let set = front
        .call(2, "system-set", json!({"change": "max_turns=9"}))
        .await
        .unwrap();

    let values = front.call(3, "system-values", json!({})).await.unwrap();

    assert_eq!(set["text"], "max_turns = 9");
    assert_eq!(values["values"], json!([{"value": "max_turns="}]));

    front.close().await;
}
