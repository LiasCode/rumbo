//! The harness as a front end sees it: a host that works in a session.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use rumbo_agent::{Error, Providers, Set, Settings, Source, serve};
use rumbo_core::{Block, CancellationToken, OnText, Stop};
use rumbo_provider::{
    Choice, CompleteParams, Completion, Description, Diagnostics, Listing, Provider, ProviderError,
    Usage,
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

    async fn close(&self) {}
}

/// Two providers, which are the same one under two names.
struct Two {
    provider: Arc<Canned>,
    /// How the first is configured.
    config: Option<Value>,
}

impl Providers for Two {
    fn all(&self) -> Result<Vec<(String, String)>, String> {
        Ok(["canned", "other"]
            .map(|name| (name.to_string(), format!("/bin/{name}")))
            .to_vec())
    }

    fn set(&self, name: &str) -> Result<Set, String> {
        match name {
            "canned" => Ok(Set {
                model: "small".to_string(),
                config: self.config.clone(),
            }),
            "other" => Ok(Set::default()),
            _ => Err(format!("there is no provider {name}")),
        }
    }

    fn connect(&self, name: &str, _diagnostics: Diagnostics) -> Result<Arc<dyn Source>, String> {
        self.set(name)?;

        Ok(self.provider.clone())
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
    let (to_host, host_reads) = tokio::io::duplex(1 << 16);
    let (host_writes, from_host) = tokio::io::duplex(1 << 16);

    let provider = Arc::new(Canned {
        held: AtomicUsize::new(held),
        ..Canned::default()
    });

    let providers = Arc::new(Two {
        provider: provider.clone(),
        config,
    });

    let stop = CancellationToken::new();

    let served = tokio::spawn(serve(
        host_reads,
        host_writes,
        settings,
        stop.clone(),
        providers,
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
            "quit",
            "status",
            "branch",
            "branch-points",
            "rename",
            "use",
            "session-set",
            "session-values",
            "providers",
            "provider-models"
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
        Arc::new(Two {
            provider: Arc::default(),
            config: None,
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

    assert!(
        events[0]["text"]
            .as_str()
            .unwrap()
            .starts_with("small {\"effort\":\"high\"} heard 1 messages")
    );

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

    assert!(
        events[0]["text"]
            .as_str()
            .unwrap()
            .starts_with("big  heard 3 messages")
    );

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
            "session: {id} (the flaky test)\ncontext: 15 tokens of 200000, 0%\n\
             spent: 1 requests, 10 input tokens, 0 read from cache, 5 output\n\
             from the cache: 0% of all input"
        )),
        "{said}"
    );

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
        ["system", "user", "assistant", "done"]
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
    assert!(events[0]["text"].as_str().unwrap().starts_with("small "));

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
