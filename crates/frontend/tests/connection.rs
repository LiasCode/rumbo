//! The host's end of the Agent Frontend Protocol, against a front end that
//! writes and reads the lines itself.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rumbo_core::{
    Asker, Block, Conversation, Event, Inbox, Loop, Model, ModelError, Observer, OnText, Request,
    Response, Stop, ToolCall, ToolResult,
};
use rumbo_frontend::{
    Attached, Connection, Described, Finished, FrontendError, Handle, History, Host, HostResult,
    Invocation, Owner, Past, Run, RunParams, SOURCE_HOST, SOURCE_PROVIDER, State, Status, Work,
};
use rumbo_provider::{Dialog, Listener, ProviderError, Report, Usage};
use serde_json::value::{RawValue, to_raw_value};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

/// A front end, by hand: what it writes the host reads, and the other way.
struct FrontEnd {
    lines: Lines<BufReader<DuplexStream>>,
    writer: DuplexStream,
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

    async fn read(&mut self) -> Value {
        self.next().await.expect("the host closed the connection")
    }
}

/// Waits for what the test expects to happen, and fails when it does not.
async fn soon<T>(expected: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), expected)
        .await
        .expect("it did not happen")
}

/// The two ends of a connection that is not open yet.
fn ends() -> (FrontEnd, DuplexStream, DuplexStream) {
    let (to_host, host_reads) = tokio::io::duplex(1 << 16);
    let (host_writes, from_host) = tokio::io::duplex(1 << 16);

    let front = FrontEnd {
        lines: BufReader::new(from_host).lines(),
        writer: to_host,
    };

    (front, host_reads, host_writes)
}

/// Opens a connection with a front end that answers `answer` to the host's
/// hello, which is returned too.
async fn open(answer: Value) -> (Result<Connection, FrontendError>, FrontEnd, Value) {
    let (mut front, reader, writer) = ends();

    let attached = Attached {
        dir: "/work".to_string(),
        provider: "canned".to_string(),
        model: "small".to_string(),
        objective: Some("fix it".to_string()),
        ..Attached::default()
    };

    let opening = tokio::spawn(async move { Connection::open(reader, writer, &attached).await });
    let hello = front.read().await;
    let mut answer = answer;

    answer["id"] = hello["id"].clone();
    front.send(answer).await;

    (opening.await.unwrap(), front, hello)
}

/// What the work of a run does, given the run it reports to.
type Script = Arc<dyn Fn(Arc<Run>) -> Work + Send + Sync>;

/// A host whose runs do what the test says.
struct Scripted {
    script: Script,
    /// Set once the connection is open, for the function that quits.
    handle: Mutex<Option<Handle>>,
    /// Lets `describe` answer.
    described: Notify,
    /// What the session holds, for a host that keeps one.
    past: Option<History>,
}

#[async_trait]
impl Host for Scripted {
    fn start(self: Arc<Self>, params: RunParams, run: Arc<Run>) -> Result<Work, String> {
        if params.model == "none" {
            return Err("no model is chosen".to_string());
        }

        Ok((self.script)(run))
    }

    async fn describe(&self) -> Result<Described, String> {
        self.described.notified().await;

        Ok(Described {
            extensions: Vec::new(),
            provider: "canned".to_string(),
            model: "small".to_string(),
            ..Described::default()
        })
    }

    async fn function(&self, name: &str, params: Option<Value>) -> Result<HostResult, String> {
        match name {
            "echo" => Ok(HostResult {
                text: params.unwrap_or_default()["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                state: State {
                    dir: "/work".to_string(),
                    ..State::default()
                },
                ..HostResult::default()
            }),

            "quit" => {
                if let Some(handle) = &*self.handle.lock().unwrap() {
                    handle.stop();
                }

                Ok(HostResult::default())
            }

            "models" => {
                self.described.notified().await;

                Ok(HostResult::default())
            }

            _ => Err(format!("the host has no function {name}")),
        }
    }

    /// A login that says where to go and asks for the code, and any other
    /// function answers with whose it is and what it was given.
    async fn invoke(
        &self,
        call: Invocation,
        dialog: Arc<dyn Dialog>,
    ) -> Result<Box<RawValue>, String> {
        let answer = match call.name.as_str() {
            "login" => {
                dialog.say("go to https://example");

                json!({"code": dialog.ask("Code?", true).await?})
            }

            _ => json!({"owner": format!("{:?}", call.owner), "given": call.params}),
        };

        Ok(to_raw_value(&answer).unwrap())
    }

    fn slow(&self, name: &str) -> bool {
        name == "models"
    }

    fn history(&self) -> Option<Result<History, String>> {
        self.past.clone().map(Ok)
    }

    fn recall(&self) -> Option<Result<Vec<String>, String>> {
        self.past
            .as_ref()
            .map(|_| Ok(vec!["and its tests".to_string(), "fix it".to_string()]))
    }
}

/// A connected front end and the host that serves it.
struct Session {
    front: FrontEnd,
    host: Arc<Scripted>,
    handle: Handle,
    served: JoinHandle<Result<(), FrontendError>>,
}

async fn serve(script: Script) -> Session {
    serve_with(script, None).await
}

/// Serves a front end with a host whose session holds `past`.
async fn serve_with(script: Script, past: Option<History>) -> Session {
    let (connection, front, _) = open(json!({"result": {"protocol": 3, "name": "test"}})).await;
    let connection = connection.unwrap();
    let handle = connection.handle();

    let host = Arc::new(Scripted {
        script,
        handle: Mutex::new(Some(handle.clone())),
        described: Notify::new(),
        past,
    });

    let served = tokio::spawn(connection.serve(host.clone()));

    Session {
        front,
        host,
        handle,
        served,
    }
}

/// Work that ends at once, as `result` says.
fn ends_with(result: Result<(), String>) -> Script {
    Arc::new(move |_| {
        let result = result.clone();

        Box::pin(async move {
            Finished {
                session: None,
                result,
            }
        })
    })
}

/// Work that goes on until its run is cancelled.
fn until_cancelled() -> Script {
    Arc::new(|run| {
        Box::pin(async move {
            run.cancel().cancelled().await;

            Finished {
                session: None,
                result: Err("cancelled".to_string()),
            }
        })
    })
}

fn run(id: i64, objective: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "run", "params": {"objective": objective}})
}

#[tokio::test]
async fn the_host_speaks_first_and_keeps_what_the_front_end_answers() {
    let answer = json!({"result": {"protocol": 3, "name": "test", "config": {"theme": "dark"}}});
    let (connection, _front, hello) = open(answer).await;
    let connection = connection.unwrap();

    assert_eq!(hello["method"], "initialize");

    assert_eq!(
        hello["params"],
        json!({"protocol": 3, "dir": "/work", "provider": "canned", "model": "small", "objective": "fix it"})
    );

    assert_eq!(connection.name(), "test");
    assert_eq!(connection.config(), Some(&json!({"theme": "dark"})));
}

#[tokio::test]
async fn a_front_end_of_another_version_is_refused() {
    let (connection, ..) = open(json!({"result": {"protocol": 2, "name": "old"}})).await;

    let Err(FrontendError::Version { name, theirs }) = connection else {
        panic!("the front end was not refused for its version");
    };

    assert_eq!((name.as_str(), theirs), ("old", 2));
}

#[tokio::test]
async fn a_front_end_that_does_not_start_says_why() {
    let answer = json!({"error": {"code": -32602, "message": "no field called colour"}});
    let (connection, ..) = open(answer).await;

    let Err(FrontendError::Refused(why)) = connection else {
        panic!("the front end's refusal was not told");
    };

    assert_eq!(why, "no field called colour");

    let (front, reader, writer) = ends();

    drop(front);

    let closed = Connection::open(reader, writer, &Attached::default()).await;

    assert!(matches!(closed, Err(FrontendError::Closed)));
}

#[tokio::test]
async fn a_run_tells_what_it_does_in_events_and_is_answered_when_it_ends() {
    let script: Script = Arc::new(|run| {
        Box::pin(async move {
            let call = ToolCall {
                id: "1".to_string(),
                name: "read".to_string(),
                args: r#"{"path": "a.txt"}"#.to_string(),
            };

            let cut = ToolCall {
                args: r#"{"path": "#.to_string(),
                ..call.clone()
            };

            let result = ToolResult {
                id: "1".to_string(),
                text: "no such file".to_string(),
                is_error: true,
                ..ToolResult::default()
            };

            run.report(Report::Thought("Files first."));
            run.event(Event::Text("Let me look"));
            run.attach("4cf0261c");
            run.event(Event::ToolStarted(&call));
            run.event(Event::ToolStarted(&cut));

            run.event(Event::ToolFinished {
                call: &call,
                result: &result,
                took: Duration::ZERO,
            });

            run.event(Event::Notice("the request was cut"));

            run.report(Report::Retrying {
                error: &ProviderError::Transient("overloaded".to_string()),
                wait: Duration::from_secs(2),
            });

            run.report(Report::Answered {
                usage: Usage {
                    input: 10,
                    output: 5,
                    cache_read: 100,
                    cache_write: 20,
                    context: None,
                },
                context_window: Some(200_000),
                took: Duration::ZERO,
            });

            Finished {
                session: Some("4cf0261c".to_string()),
                result: Ok(()),
            }
        })
    });

    let mut session = serve(script).await;

    session.front.send(run(7, "look at a.txt")).await;

    let mut events = Vec::new();

    let answer = loop {
        let message = session.front.read().await;

        if message["method"] != "event" {
            break message;
        }

        events.push(message["params"].clone());
    };

    assert_eq!(
        events,
        [
            json!({"type": "thought", "run": 7, "text": "Files first."}),
            json!({"type": "text", "run": 7, "text": "Let me look"}),
            json!({"type": "tool_started", "run": 7, "session": "4cf0261c", "name": "read", "args": {"path": "a.txt"}}),
            json!({"type": "tool_started", "run": 7, "session": "4cf0261c", "name": "read", "args": "{\"path\": "}),
            json!({"type": "tool_finished", "run": 7, "session": "4cf0261c", "name": "read", "result": "no such file", "failed": true}),
            json!({"type": "log", "run": 7, "session": "4cf0261c", "text": "the request was cut", "source": "host"}),
            json!({"type": "log", "run": 7, "session": "4cf0261c", "text": "request failed (overloaded); retrying in 2 s", "source": "host"}),
            json!({"type": "turn", "run": 7, "session": "4cf0261c",
                "usage": {"input": 10, "output": 5, "cache_read": 100, "cache_write": 20},
                "context": 135, "window": 200_000}),
        ]
    );

    assert_eq!(
        answer,
        json!({"jsonrpc": "2.0", "id": 7, "result": {"status": "done", "session": "4cf0261c"}})
    );
}

#[tokio::test]
async fn a_run_that_fails_says_why() {
    let mut session = serve(ends_with(Err("the model refused".to_string()))).await;

    session.front.send(run(1, "go")).await;

    assert_eq!(
        session.front.read().await["result"],
        json!({"status": "failed", "error": "the model refused"})
    );

    // The session stays usable.
    session.front.send(run(2, "again")).await;

    assert_eq!(session.front.read().await["id"], 2);
}

#[tokio::test]
async fn a_run_that_cannot_start_is_refused() {
    let mut session = serve(until_cancelled()).await;

    let refused = |message: Value| (message["id"].clone(), message["error"]["message"].clone());

    session
        .front
        .send(json!({"id": 1, "method": "run", "params": {}}))
        .await;

    assert_eq!(
        refused(session.front.read().await),
        (
            json!(1),
            json!("run needs an id and either an objective, files, or resume")
        )
    );

    session
        .front
        .send(json!({"id": 2, "method": "run", "params": {"objective": "go", "resume": true}}))
        .await;

    assert_eq!(session.front.read().await["error"]["code"], -32602);

    session
        .front
        .send(json!({"id": 3, "method": "run", "params": {"objective": "go", "model": "none"}}))
        .await;

    assert_eq!(
        refused(session.front.read().await),
        (json!(3), json!("no model is chosen"))
    );

    // One the host refused left nothing behind: the next one starts.
    session.front.send(run(4, "go")).await;
    session.front.send(run(5, "and this")).await;

    assert_eq!(
        refused(session.front.read().await),
        (
            json!(5),
            json!("a run is in progress; tell it with steer, or wait for it to end")
        )
    );
}

#[tokio::test]
async fn a_cancelled_run_is_answered_as_cancelled() {
    let mut session = serve(until_cancelled()).await;

    session.front.send(run(1, "go")).await;

    // A cancel that names another run stops nothing.
    session
        .front
        .send(json!({"method": "cancel", "params": {"run": 9}}))
        .await;

    session
        .front
        .send(json!({"id": 2, "method": "invoke", "params": {"target": "host", "name": "echo", "params": {"text": "still here"}}}))
        .await;

    assert_eq!(session.front.read().await["result"]["text"], "still here");

    session.front.send(json!({"method": "cancel"})).await;

    assert_eq!(
        session.front.read().await,
        json!({"jsonrpc": "2.0", "id": 1, "result": {"status": "cancelled"}})
    );
}

#[tokio::test]
async fn what_a_run_is_told_is_answered_once_the_model_was_told() {
    let taken = Arc::new(Notify::new());
    let take = taken.clone();

    let script: Script = Arc::new(move |run| {
        let take = take.clone();

        Box::pin(async move {
            take.notified().await;

            // What the loop does with what it takes: it tells the model,
            // and says so.
            for said in run.take() {
                run.event(Event::Steered(&said));
            }

            take.notified().await;

            Finished {
                session: None,
                result: Ok(()),
            }
        })
    });

    let mut session = serve(script).await;

    session.front.send(run(1, "go")).await;

    session
        .front
        .send(json!({"id": 2, "method": "steer", "params": {"run": 1, "text": "use v2"}}))
        .await;

    session
        .front
        .send(json!({"id": 3, "method": "steer", "params": {"files": ["a.png"]}}))
        .await;

    session
        .front
        .send(json!({"id": 4, "method": "steer", "params": {"text": "  "}}))
        .await;

    assert_eq!(
        session.front.read().await["error"]["message"],
        "steer needs an id and a text or files"
    );

    session
        .front
        .send(json!({"id": 5, "method": "steer", "params": {"run": 8, "text": "hello"}}))
        .await;

    assert_eq!(
        session.front.read().await["error"]["message"],
        "that run is not in progress; send it as a new task"
    );

    taken.notify_one();

    assert_eq!(
        session.front.read().await,
        json!({"jsonrpc": "2.0", "id": 2, "result": {}})
    );

    assert_eq!(session.front.read().await["id"], 3);

    // What arrives after the loop last looked never reaches the model.
    session
        .front
        .send(json!({"id": 6, "method": "steer", "params": {"text": "too late"}}))
        .await;

    session
        .front
        .send(json!({"id": 7, "method": "invoke", "params": {"target": "host", "name": "echo"}}))
        .await;

    assert_eq!(session.front.read().await["id"], 7);

    taken.notify_one();

    let late = session.front.read().await;

    assert_eq!(late["id"], 6);

    assert_eq!(
        late["error"]["message"],
        "the run ended before this reached the model; send it as a new task"
    );

    assert_eq!(session.front.read().await["result"]["status"], "done");

    session
        .front
        .send(json!({"id": 8, "method": "steer", "params": {"text": "anyone?"}}))
        .await;

    assert_eq!(session.front.read().await["error"]["code"], -32602);
}

#[tokio::test]
async fn describe_is_answered_when_the_host_knows_without_holding_up_the_rest() {
    let mut session = serve(ends_with(Ok(()))).await;

    session
        .front
        .send(json!({"id": 1, "method": "describe"}))
        .await;

    session.front.send(run(2, "go")).await;

    assert_eq!(session.front.read().await["id"], 2);

    session.host.described.notify_one();

    assert_eq!(
        session.front.read().await,
        json!({"jsonrpc": "2.0", "id": 1, "result": {"provider": "canned", "model": "small", "offers": {}}})
    );

    // One the front end gives up is answered with an error.
    session
        .front
        .send(json!({"id": 3, "method": "describe"}))
        .await;

    session
        .front
        .send(json!({"method": "cancel", "params": {"invoke": 3}}))
        .await;

    let given_up = session.front.read().await;

    assert_eq!(given_up["id"], 3);
    assert_eq!(given_up["error"]["message"], "cancelled before it finished");
}

#[tokio::test]
async fn a_function_of_the_host_is_called_by_name() {
    let mut session = serve(ends_with(Ok(()))).await;

    let invoke = |id: i64, params: Value| json!({"id": id, "method": "invoke", "params": params});

    session
        .front
        .send(invoke(
            1,
            json!({"target": "host", "name": "echo", "params": {"text": "hi"}}),
        ))
        .await;

    assert_eq!(
        session.front.read().await,
        json!({"jsonrpc": "2.0", "id": 1, "result": {"text": "hi", "state": {"dir": "/work", "provider": "", "model": ""}}})
    );

    session
        .front
        .send(invoke(2, json!({"target": "host", "name": "nothing"})))
        .await;

    assert_eq!(
        session.front.read().await["error"],
        json!({"code": -32603, "message": "the host has no function nothing"})
    );

    session
        .front
        .send(invoke(3, json!({"target": "host"})))
        .await;

    assert_eq!(
        session.front.read().await["error"]["message"],
        "invoke needs the name of a function"
    );
}

#[tokio::test]
async fn a_slow_function_does_not_hold_up_what_comes_after_it() {
    let mut session = serve(ends_with(Ok(()))).await;

    let invoke = |id: i64, name: &str| json!({"id": id, "method": "invoke", "params": {"target": "host", "name": name}});

    session.front.send(invoke(1, "models")).await;
    session.front.send(invoke(2, "echo")).await;

    assert_eq!(session.front.read().await["id"], 2);

    // It can be given up, like a description.
    session
        .front
        .send(json!({"method": "cancel", "params": {"invoke": 1}}))
        .await;

    let given_up = session.front.read().await;

    assert_eq!(given_up["id"], 1);
    assert_eq!(given_up["error"]["message"], "cancelled before it finished");
}

#[tokio::test]
async fn a_function_of_a_provider_talks_with_the_person_while_it_works() {
    let mut session = serve(ends_with(Ok(()))).await;

    let login = |id: i64| json!({"id": id, "method": "invoke", "params": {"name": "login"}});

    session.front.send(login(4)).await;

    assert_eq!(
        session.front.read().await["params"],
        json!({"type": "text", "invoke": 4, "text": "go to https://example"})
    );

    let asked = session.front.read().await;

    assert_eq!(asked["method"], "ask");
    assert_eq!(
        asked["params"],
        json!({"invoke": 4, "text": "Code?", "secret": true})
    );

    // An answer to nothing the host asked is dropped, and the question
    // holds up nothing that comes after it.
    session
        .front
        .send(json!({"id": 99, "result": {"text": "lost"}}))
        .await;
    session
        .front
        .send(json!({"id": 5, "method": "invoke", "params": {
            "target": "extension", "extension": "notes", "name": "forget", "params": {"n": 1.0}}}))
        .await;

    assert_eq!(
        session.front.read().await["result"],
        json!({"owner": format!("{:?}", Owner::Extension("notes".to_string())), "given": {"n": 1.0}})
    );

    session
        .front
        .send(json!({"id": asked["id"], "result": {"text": "4711"}}))
        .await;

    let answer = session.front.read().await;

    assert_eq!(answer["id"], 4);
    assert_eq!(answer["result"], json!({"code": "4711"}));

    // A person who declines, and one who gives the whole function up.
    session.front.send(login(6)).await;
    session.front.read().await;

    let second = session.front.read().await;

    assert_ne!(second["id"], asked["id"]);

    session
        .front
        .send(json!({"id": second["id"], "error": {"code": 1, "message": "not now"}}))
        .await;

    assert_eq!(
        session.front.read().await["error"]["message"],
        json!("not now")
    );

    session.front.send(login(7)).await;
    session.front.read().await;
    session.front.read().await;
    session
        .front
        .send(json!({"method": "cancel", "params": {"invoke": 7}}))
        .await;

    let given_up = session.front.read().await;

    assert_eq!(given_up["id"], 7);
    assert_eq!(given_up["error"]["message"], "cancelled before it finished");

    // Whose function it is has to be known.
    for target in [
        json!({"target": "extension"}),
        json!({"target": "somebody"}),
    ] {
        let mut params = target;

        params["name"] = json!("login");
        session
            .front
            .send(json!({"id": 8, "method": "invoke", "params": params}))
            .await;

        assert_eq!(session.front.read().await["error"]["code"], -32602);
    }
}

#[tokio::test]
async fn what_the_host_does_not_have_is_not_found() {
    let mut session = serve(ends_with(Ok(()))).await;

    for (id, method) in [(1, "history"), (2, "recall"), (3, "dance")] {
        session
            .front
            .send(json!({"id": id, "method": method, "params": {}}))
            .await;

        let answer = session.front.read().await;

        assert_eq!(
            (&answer["id"], &answer["error"]["code"]),
            (&json!(id), &json!(-32601))
        );
    }

    // Neither a line that is not a message nor a notification it does not
    // know is answered, and the connection goes on.
    session.front.writer.write_all(b"not json\n").await.unwrap();
    session.front.send(json!({"method": "dance"})).await;
    session
        .front
        .send(json!({"id": 5, "method": "dance"}))
        .await;

    assert_eq!(session.front.read().await["id"], 5);
}

#[tokio::test]
async fn a_history_is_told_in_the_events_of_the_runs_that_made_it() {
    let past = History {
        session: Some("4cf0261c".to_string()),
        events: vec![
            Past::Context {
                sections: vec!["environment".to_string()],
            },
            Past::Objective {
                text: "fix it".to_string(),
                files: vec!["log.txt".to_string()],
            },
            Past::Steer {
                text: "and its tests".to_string(),
                files: Vec::new(),
            },
            Past::Text("Let me look".to_string()),
            Past::ToolStarted {
                name: "read".to_string(),
                args: r#"{"path": "a.txt"}"#.to_string(),
            },
            Past::ToolFinished {
                name: "read".to_string(),
                result: "no such file".to_string(),
                failed: true,
            },
            Past::Turn {
                usage: Usage {
                    input: 900,
                    output: 40,
                    ..Usage::default()
                },
                context: 940,
                window: None,
            },
            Past::Log {
                text: "the conversation was summarized".to_string(),
                source: SOURCE_HOST,
            },
            Past::Turn {
                usage: Usage::default(),
                context: 0,
                window: None,
            },
            Past::Ended {
                status: Status::Failed,
                text: "the model refused".to_string(),
                took: Some(Duration::from_millis(12_840)),
            },
            Past::Ended {
                status: Status::Done,
                text: String::new(),
                took: None,
            },
        ],
    };

    let mut session = serve_with(ends_with(Ok(())), Some(past)).await;

    session
        .front
        .send(json!({"id": 1, "method": "history"}))
        .await;

    let zero = json!({"input": 0, "output": 0, "cache_read": 0, "cache_write": 0});

    assert_eq!(
        session.front.read().await["result"],
        json!({"session": "4cf0261c", "events": [
            {"type": "context", "session": "4cf0261c", "sections": ["environment"]},
            {"type": "objective", "session": "4cf0261c", "text": "fix it", "files": ["log.txt"]},
            {"type": "steer", "session": "4cf0261c", "text": "and its tests"},
            {"type": "text", "session": "4cf0261c", "text": "Let me look"},
            {"type": "tool_started", "session": "4cf0261c", "name": "read", "args": {"path": "a.txt"}},
            {"type": "tool_finished", "session": "4cf0261c", "name": "read", "result": "no such file", "failed": true},
            {"type": "turn", "session": "4cf0261c", "usage": {"input": 900, "output": 40, "cache_read": 0, "cache_write": 0}, "context": 940},
            {"type": "log", "session": "4cf0261c", "text": "the conversation was summarized", "source": "host"},
            {"type": "turn", "session": "4cf0261c", "usage": zero},
            {"type": "ended", "session": "4cf0261c", "status": "failed", "text": "the model refused", "took": 12840},
            {"type": "ended", "session": "4cf0261c", "status": "done"},
        ]})
    );

    session
        .front
        .send(json!({"id": 2, "method": "recall", "params": {}}))
        .await;

    assert_eq!(
        session.front.read().await["result"],
        json!({"asked": ["and its tests", "fix it"]})
    );

    // A new session holds nothing yet, and has no id.
    let mut session = serve_with(ends_with(Ok(())), Some(History::default())).await;

    session
        .front
        .send(json!({"id": 1, "method": "history"}))
        .await;

    assert_eq!(session.front.read().await["result"], json!({"events": []}));
}

#[tokio::test]
async fn what_no_run_did_names_no_run() {
    let mut session = serve(ends_with(Ok(()))).await;

    session.handle.log(SOURCE_PROVIDER, "rate limited");

    assert_eq!(
        session.front.read().await,
        json!({"jsonrpc": "2.0", "method": "event", "params": {"type": "log", "text": "rate limited", "source": "provider"}})
    );
}

#[tokio::test]
async fn closing_the_connection_cancels_the_run_and_ends_the_host() {
    let session = serve(until_cancelled()).await;
    let Session {
        mut front, served, ..
    } = session;

    front.send(run(1, "go")).await;

    // The run is in progress once something after it is answered.
    front
        .send(json!({"id": 2, "method": "invoke", "params": {"target": "host", "name": "echo"}}))
        .await;

    assert_eq!(front.read().await["id"], 2);

    front.writer.shutdown().await.unwrap();

    assert_eq!(front.read().await["result"]["status"], "cancelled");
    assert_eq!(front.next().await, None);

    served.await.unwrap().unwrap();
}

#[tokio::test]
async fn the_host_ends_the_connection_itself() {
    // After the request that asks it to quit is answered.
    let mut session = serve(until_cancelled()).await;

    session.front.send(run(1, "go")).await;

    session
        .front
        .send(json!({"id": 2, "method": "invoke", "params": {"target": "host", "name": "quit"}}))
        .await;

    assert_eq!(session.front.read().await["id"], 2);
    assert_eq!(session.front.read().await["result"]["status"], "cancelled");
    assert_eq!(session.front.next().await, None);

    session.served.await.unwrap().unwrap();

    // At once, when the system asks.
    let mut session = serve(until_cancelled()).await;

    session.front.send(run(1, "go")).await;
    session
        .front
        .send(json!({"id": 2, "method": "describe"}))
        .await;

    session
        .front
        .send(json!({"id": 3, "method": "invoke", "params": {"target": "host", "name": "echo"}}))
        .await;

    assert_eq!(session.front.read().await["id"], 3);

    session.handle.shutdown();

    let mut ended = [session.front.read().await, session.front.read().await];

    ended.sort_by_key(|message| message["id"].as_i64());

    assert_eq!(ended[0]["result"]["status"], "cancelled");
    assert_eq!(ended[1]["error"]["message"], "cancelled before it finished");
    assert_eq!(session.front.next().await, None);

    session.served.await.unwrap().unwrap();
}

/// A model that answers what it is given, in order, and tells the test when
/// it is asked.
struct Canned {
    answers: Mutex<Vec<&'static str>>,
    asked: Arc<Notify>,
    go: Arc<Notify>,
}

#[async_trait]
impl Model for Canned {
    async fn respond(
        &self,
        request: Request<'_>,
        on_text: &mut OnText<'_>,
    ) -> Result<Response, ModelError> {
        self.asked.notify_one();
        self.go.notified().await;

        let answer = self.answers.lock().unwrap().remove(0);
        let heard = request.messages.len();
        let text = format!("{answer} ({heard})");

        on_text(&text);

        Ok(Response {
            content: vec![Block::text(text)],
            stop: Stop::End,
        })
    }
}

#[tokio::test]
async fn a_tool_tells_and_asks_the_person_who_follows_the_run() {
    let script: Script = Arc::new(|run| {
        Box::pin(async move {
            let call = ToolCall {
                id: "1".to_string(),
                name: "guard".to_string(),
                args: "{}".to_string(),
            };

            run.attach("4cf0261c");
            run.event(Event::ToolProgress {
                call: &call,
                text: "half way",
            });

            let first = run.ask(&call, "Sure?", false).await;
            let second = run.ask(&call, "Really?", true).await;

            Finished {
                session: None,
                result: Err(format!("{first:?} {second:?}")),
            }
        })
    });

    let mut session = serve(script.clone()).await;

    session.front.send(run(4, "go")).await;

    assert_eq!(
        session.front.read().await["params"],
        json!({"type": "tool_progress", "run": 4, "session": "4cf0261c", "name": "guard", "text": "half way"})
    );

    let asked = session.front.read().await;

    assert_eq!(asked["method"], "ask");
    assert_eq!(
        asked["params"],
        json!({"run": 4, "session": "4cf0261c", "name": "guard", "text": "Sure?"})
    );

    session
        .front
        .send(json!({"id": asked["id"], "result": {"text": "yes"}}))
        .await;

    let asked = session.front.read().await;

    assert_eq!(asked["params"]["secret"], true);

    session
        .front
        .send(json!({"id": asked["id"], "error": {"code": 1, "message": "no"}}))
        .await;

    assert_eq!(
        session.front.read().await["result"]["error"],
        r#"Ok("yes") Err("no")"#
    );

    // A cancel of the run takes its question back.
    let mut session = serve(script).await;

    session.front.send(run(4, "go")).await;
    session.front.read().await;
    session.front.read().await;
    session
        .front
        .send(json!({"method": "cancel", "params": {"run": 4}}))
        .await;

    assert_eq!(session.front.read().await["result"]["status"], "cancelled");
}

#[tokio::test]
async fn the_loop_of_the_core_works_for_a_front_end() {
    let asked = Arc::new(Notify::new());
    let go = Arc::new(Notify::new());

    let model = Arc::new(Canned {
        answers: Mutex::new(vec!["first", "second"]),
        asked: asked.clone(),
        go: go.clone(),
    });

    let script: Script = Arc::new(move |run| {
        let model = model.clone();

        Box::pin(async move {
            let agent_loop = Loop {
                model,
                tools: Vec::new(),
                system: String::new(),
                dir: std::env::temp_dir(),
                observer: run.clone(),
                inbox: Some(run.clone()),
                asker: None,
                compactor: None,
                max_turns: None,
            };

            let mut conversation = Conversation::new();

            conversation.say("go");

            let ended = agent_loop.run(&mut conversation, run.cancel()).await;

            Finished {
                session: None,
                result: ended.map_err(|error| error.to_string()),
            }
        })
    });

    let mut session = serve(script).await;

    session.front.send(run(1, "go")).await;
    soon(asked.notified()).await;

    // Said while the model answers, so the run goes on for the model to
    // read it.
    session
        .front
        .send(json!({"id": 2, "method": "steer", "params": {"text": "and the tests", "files": ["/tmp/log.txt"]}}))
        .await;

    session
        .front
        .send(json!({"id": 3, "method": "invoke", "params": {"target": "host", "name": "echo"}}))
        .await;

    assert_eq!(session.front.read().await["id"], 3);

    go.notify_one();

    assert_eq!(session.front.read().await["params"]["text"], "first (1)");
    assert_eq!(
        session.front.read().await,
        json!({"jsonrpc": "2.0", "id": 2, "result": {}})
    );

    soon(asked.notified()).await;
    go.notify_one();

    // The model was sent what it said and what it was told.
    assert_eq!(session.front.read().await["params"]["text"], "second (3)");
    assert_eq!(session.front.read().await["result"]["status"], "done");
}
