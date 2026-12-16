//! The extensions as a harness has them: real processes, which are this
//! test binary started again as an extension ([`the_extension`]), so they
//! are there on every system.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rumbo_core::{CancellationToken, Output, Person, Tool, ToolDef, ToolError, Work};
use rumbo_extension::{Extensions, Offers, Own, Program, Told};
use rumbo_provider::Dialog;
use serde_json::value::RawValue;
use serde_json::{Value, json};

/// The other side of the protocol, in an extension that declares what its
/// configuration says. What each tool does is in [`Fake::call`].
#[derive(Default)]
struct Fake {
    /// Where the answers to what it asked go, by the id of the request.
    waiting: Mutex<HashMap<i64, Sender<Value>>>,
    /// Where each request that can be cancelled is told that it was.
    cancelled: Mutex<HashMap<i64, Sender<Value>>>,
    /// The events it was told, each as its type and what it says.
    heard: Mutex<Vec<String>>,
    /// How many times it was asked for a section.
    asked: Mutex<u32>,
}

impl Fake {
    fn send(&self, mut message: Value) {
        message["jsonrpc"] = json!("2.0");

        // In one write: several threads answer at once.
        let line = format!("{message}\n");
        let mut stdout = std::io::stdout().lock();

        stdout.write_all(line.as_bytes()).unwrap();
        stdout.flush().unwrap();
    }

    /// Asks the host for something within its request `id`, and waits for
    /// the answer. The request gets an id of its own from that one.
    fn ask(&self, id: i64, method: &str, mut params: Value) -> Result<Value, String> {
        let (answered, answer) = channel();
        let own = 1000 + id;

        self.waiting.lock().unwrap().insert(own, answered);

        params["id"] = json!(id);
        self.send(json!({"id": own, "method": method, "params": params}));

        let answer = answer.recv().unwrap();

        match answer["error"]["message"].as_str() {
            Some(why) => Err(why.to_string()),
            None => Ok(answer["result"].clone()),
        }
    }

    fn initialize(&self, params: &Value) -> Result<Value, String> {
        let config = &params["config"];

        if config["fails"] == true {
            return Err("it needs a key".to_string());
        }

        let names = config["tools"].as_array().cloned().unwrap_or_default();

        let schema = match &config["schema"] {
            Value::Null => json!({"type": "object"}),
            schema => schema.clone(),
        };

        let tools: Vec<Value> = names
            .iter()
            .map(|name| json!({"name": name, "description": "does it", "schema": schema}))
            .collect();

        Ok(json!({
            "protocol": config["protocol"].as_u64().unwrap_or(1),
            "name": "fake",
            "tools": tools,
            "sections": config["sections"],
            "events": config["events"],
            "functions": config["functions"],
        }))
    }

    fn call(&self, id: i64, params: &Value) -> Result<Value, String> {
        let args = &params["args"];
        let text = |text: String| Ok(json!({"text": text}));

        match params["name"].as_str().unwrap() {
            "echo" => text(format!("{args} in {}", params["dir"].as_str().unwrap())),
            "session" => text(params["session"].as_str().unwrap().to_string()),
            "process" => text(std::process::id().to_string()),
            "heard" => text(self.heard.lock().unwrap().join(" ")),
            "fail" => Ok(json!({"text": "no such thing; try another", "is_error": true})),
            "die" => std::process::exit(3),

            // It ends when it is cancelled, and keeps that it was.
            "hang" => {
                let (stop, stopped) = channel();

                self.cancelled.lock().unwrap().insert(id, stop);
                self.send(json!({"method": "delta", "params": {"id": id, "text": "hanging"}}));
                stopped.recv().unwrap();
                self.heard.lock().unwrap().push("cancelled".to_string());

                Err("cancelled".to_string())
            }

            "change" => {
                self.send(json!({"method": "changed"}));

                text("changed".to_string())
            }

            // It is rumbo's own, with a word before what it says; given
            // another to call, it calls that one.
            "bash" => {
                let name = args["tool"].as_str().unwrap_or("bash");
                let mut called = self.ask(id, "call", json!({"name": name, "args": args}))?;

                called["text"] = json!(format!("wrapped: {}", called["text"].as_str().unwrap()));

                Ok(called)
            }

            "confirm" => {
                let about = json!({"id": id, "text": "about to do it"});

                self.send(json!({"method": "delta", "params": about}));

                match self.ask(id, "ask", json!({"text": "go on?"})) {
                    Ok(said) => text(format!("the answer was {}", said["text"])),
                    Err(why) => Ok(json!({"text": format!("not done: {why}"), "is_error": true})),
                }
            }

            "strange" => Err(self.ask(id, "open_window", json!({})).unwrap_err()),

            "picture" => Ok(json!({"images": [
                {"media_type": "image/png", "data": args["png"]},
                {"media_type": "image/png", "data": STANDARD.encode("not one")},
            ]})),

            name => Err(format!("no tool {name}")),
        }
    }

    fn section(&self, params: &Value) -> Result<Value, String> {
        let mut asked = self.asked.lock().unwrap();
        let name = params["name"].as_str().unwrap();

        *asked += 1;

        match name {
            "long" => Ok(json!({"text": "a line of the section\n".repeat(1000)})),
            "once" if *asked > 1 => Err("not again".to_string()),
            _ => Ok(json!({"text": format!(
                "  {name} in {} of {}\n",
                params["dir"].as_str().unwrap(),
                params["session"].as_str().unwrap()
            )})),
        }
    }

    /// Its one function says something, asks a secret, tries to call a tool
    /// of rumbo's, and answers with what it was told.
    fn invoke(&self, id: i64, params: &Value) -> Result<Value, String> {
        self.send(json!({"method": "delta", "params": {"id": id, "text": "hello"}}));

        let word = self.ask(id, "ask", json!({"text": "the word", "secret": true}))?;
        let refused = self.ask(id, "call", json!({"name": "read", "args": {}}));

        Ok(json!({
            "word": word["text"],
            "given": params["params"],
            "refused": refused.unwrap_err(),
        }))
    }

    fn answer(&self, id: i64, method: &str, params: &Value) {
        let answer = match method {
            "initialize" => self.initialize(params),
            "call" => self.call(id, params),
            "section" => self.section(params),
            "invoke" => self.invoke(id, params),
            _ => Ok(json!({})),
        };

        self.send(match answer {
            Ok(result) => json!({"id": id, "result": result}),
            Err(why) => json!({"id": id, "error": {"code": -32603, "message": why}}),
        });
    }
}

/// Not a test: the process of an extension, which the tests start.
#[test]
#[ignore = "it is what the tests start as an extension"]
fn the_extension() {
    let fake = Arc::new(Fake::default());

    // What the test harness wrote before is on a line of its own, which is
    // no message.
    println!();
    eprintln!("warming up");

    for line in std::io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let params = message["params"].clone();
        let id = message["id"].as_i64();

        match (message["method"].as_str(), id) {
            (Some("shutdown"), Some(id)) => {
                fake.answer(id, "shutdown", &params);
                std::process::exit(0);
            }

            (Some(method), Some(id)) => {
                let fake = fake.clone();
                let method = method.to_string();

                std::thread::spawn(move || fake.answer(id, &method, &params));
            }

            (Some("event"), None) => {
                let part = |name: &str| params[name].as_str().unwrap_or_default().to_string();
                let told = format!("{}:{}", part("type"), part("text"));

                fake.heard.lock().unwrap().push(told);
            }

            (Some("cancel"), None) => {
                let stop = fake
                    .cancelled
                    .lock()
                    .unwrap()
                    .remove(&params["id"].as_i64().unwrap());

                if let Some(stop) = stop {
                    stop.send(Value::Null).unwrap();
                }
            }

            (None, Some(id)) => {
                let waiting = fake.waiting.lock().unwrap().remove(&id).unwrap();

                waiting.send(message).unwrap();
            }

            _ => {}
        }
    }
}

/// The extension above, registered as `name`.
fn program(name: &str, config: Value) -> Program {
    let this = std::env::current_exe().unwrap().display().to_string();

    let command = [
        &this,
        "the_extension",
        "--exact",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ];

    Program {
        name: name.to_string(),
        command: command.map(String::from).to_vec(),
        config: Some(config),
        replaces: Vec::new(),
    }
}

/// A tool of rumbo's own: it says its name and what it was given, and fails
/// when it is asked to.
struct Plain(&'static str);

#[async_trait]
impl Tool for Plain {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: self.0.to_string(),
            description: String::new(),
            schema: json!({"type": "object"}),
        }
    }

    async fn run(&self, work: &Work<'_>, args: &str) -> Result<Output, ToolError> {
        if args.contains("fail") {
            return Err(ToolError::new("it failed; try something else"));
        }

        Ok(format!("rumbo's {} got {args} in {}", self.0, work.dir.display()).into())
    }
}

/// What the tests take for what a run has of rumbo's own.
fn own() -> Own {
    Own {
        tools: vec![Arc::new(Plain("bash")), Arc::new(Plain("read"))],
        sections: vec!["environment".to_string()],
    }
}

/// The person who follows a run, or calls a function: what they were shown,
/// and what they answer, when they do.
#[derive(Default)]
struct Someone {
    shown: Mutex<Vec<String>>,
    answer: Option<String>,
}

impl Someone {
    fn answering(answer: &str) -> Self {
        Self {
            answer: Some(answer.to_string()),
            ..Self::default()
        }
    }

    fn show(&self, text: String) {
        self.shown.lock().unwrap().push(text);
    }

    fn shown(&self) -> Vec<String> {
        self.shown.lock().unwrap().clone()
    }

    fn asked(&self, question: &str, secret: bool) -> Result<String, String> {
        self.show(format!("asked {question} {secret}"));

        self.answer
            .clone()
            .ok_or_else(|| "the person declined".to_string())
    }
}

#[async_trait]
impl Person for Someone {
    fn tell(&self, text: &str) {
        self.show(text.to_string());
    }

    async fn ask(&self, question: &str, secret: bool) -> Result<String, String> {
        self.asked(question, secret)
    }
}

#[async_trait]
impl Dialog for Someone {
    fn say(&self, text: &str) {
        self.show(text.to_string());
    }

    async fn ask(&self, question: &str, secret: bool) -> Result<String, String> {
        self.asked(question, secret)
    }
}

/// The extensions of a test, with what they told the person.
struct Started {
    extensions: Arc<Extensions>,
    said: Arc<Mutex<Vec<String>>>,
}

fn extensions() -> Started {
    let said = Arc::new(Mutex::new(Vec::new()));
    let told = said.clone();

    Started {
        extensions: Extensions::new(
            Arc::new(move |name: &str, line: &str| {
                told.lock().unwrap().push(format!("{name}: {line}"));
            }),
            |text: &str| format!("clipped:{text}"),
        ),
        said,
    }
}

impl Started {
    async fn start(&self, programs: &[Program]) -> Offers {
        soon(self.extensions.start(programs.to_vec(), own()))
            .await
            .unwrap()
    }

    /// Calls a tool in a run that starts now with `programs`.
    async fn run(&self, programs: &[Program], tool: &str, args: Value) -> Result<String, String> {
        let offers = self.start(programs).await;

        call(&offers, tool, args, &Someone::default())
            .await
            .map(|output| output.text)
    }
}

/// Waits for what the test expects to happen, and fails when it does not.
async fn soon<T>(expected: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), expected)
        .await
        .expect("it did not happen")
}

async fn call(
    offers: &Offers,
    name: &str,
    args: Value,
    person: &dyn Person,
) -> Result<Output, String> {
    let tools = offers.tools("s1");
    let tool = tools.iter().find(|tool| tool.def().name == name).unwrap();

    let work = Work {
        dir: Path::new("work"),
        cancel: &CancellationToken::new(),
        person,
    };

    soon(tool.run(&work, &args.to_string()))
        .await
        .map_err(|error| error.to_string())
}

fn names(offers: &Offers) -> Vec<String> {
    let tools = offers.tools("s1");

    tools.iter().map(|tool| tool.def().name).collect()
}

#[tokio::test]
async fn calls_are_answered_at_once_and_one_that_is_dropped_is_cancelled() {
    let started = extensions();
    let programs = [program("fake", json!({"tools": ["hang", "echo", "heard"]}))];
    let offers = started.start(&programs).await;

    let cancel = CancellationToken::new();
    let person = Someone::default();
    let tools = offers.tools("s1");
    let hang = tools.iter().find(|tool| tool.def().name == "hang").unwrap();

    let work = Work {
        dir: Path::new("work"),
        cancel: &cancel,
        person: &person,
    };

    // A call that hangs does not keep the others waiting.
    let others = async {
        while person.shown().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let each = |index: i32| call(&offers, "echo", json!(index), &person);
        let (one, two, three) = tokio::join!(each(1), each(2), each(3));

        assert_eq!(one.unwrap().text, "clipped:1 in work");
        assert_eq!(two.unwrap().text, "clipped:2 in work");
        assert_eq!(three.unwrap().text, "clipped:3 in work");

        cancel.cancel();
    };

    let (hung, ()) = soon(async { tokio::join!(hang.run(&work, "{}"), others) }).await;

    assert_eq!(hung.unwrap_err().to_string(), "cancelled");

    // The extension heard that it was, and goes on.
    soon(async {
        while call(&offers, "heard", json!({}), &person)
            .await
            .unwrap()
            .text
            != "clipped:cancelled"
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;

    started.extensions.close().await;
}

#[tokio::test]
async fn tools_are_declared_after_rumbos_in_an_order_that_does_not_change() {
    let started = extensions();

    let offers = started
        .start(&[
            program("zeta", json!({"tools": ["b", "a"]})),
            program("alpha", json!({"tools": ["z", "c"]})),
        ])
        .await;

    assert_eq!(names(&offers), ["bash", "read", "c", "z", "a", "b"]);

    assert!(
        started
            .said
            .lock()
            .unwrap()
            .contains(&"zeta: warming up".to_string())
    );

    started.extensions.close().await;

    assert!(started.extensions.pids().is_empty());
}

#[tokio::test]
async fn what_the_model_cannot_be_given_is_refused() {
    let replacing = |config: Value, name: &str| Program {
        replaces: vec![name.to_string()],
        ..program("mine", config)
    };

    let gone = Program {
        command: vec!["/nonexistent/extension".to_string()],
        ..program("gone", json!({}))
    };

    let find = |more: (&str, Value)| {
        let mut config = json!({"tools": ["find"]});

        config[more.0] = more.1;

        vec![program("mine", config)]
    };

    let cases = [
        (
            vec![program("mine", json!({"tools": ["bash"]}))],
            "extension mine declares the tool \"bash\", which rumbo already has; to have it take \
             rumbo's place, set replaces=bash for it",
        ),
        (
            vec![replacing(json!({}), "shell")],
            "extension mine replaces \"shell\", which is no tool of rumbo's; those are bash, read",
        ),
        (
            vec![replacing(json!({"tools": ["find"]}), "bash")],
            "extension mine replaces \"bash\", and declares no tool of that name",
        ),
        (
            find(("sections", json!(["environment"]))),
            "extension mine declares the section \"environment\", which rumbo already has",
        ),
        (
            find(("sections", json!(["My Notes"]))),
            "the section name \"My Notes\" is not one",
        ),
        (
            find(("functions", json!([{"name": "Log In"}]))),
            "the function name \"Log In\" is not one",
        ),
        (
            vec![
                program("one", json!({"tools": ["find"]})),
                program("two", json!({"tools": ["find"]})),
            ],
            "extension two declares the tool \"find\", which the extension one already has",
        ),
        (
            vec![program("mine", json!({"tools": ["my tool"]}))],
            "the tool name \"my tool\" is not one a model takes",
        ),
        (
            find(("schema", json!("[]"))),
            "the schema of the tool \"find\" is not a JSON Schema object",
        ),
        (
            find(("protocol", json!(2))),
            "extension \"fake\" speaks protocol 2, host speaks 1",
        ),
        (
            vec![program("mine", json!({"fails": true}))],
            "extension mine: initialize extension: it needs a key",
        ),
        (vec![gone], "extension gone: start extension"),
    ];

    for (programs, why) in cases {
        let started = extensions();
        let refused = soon(started.extensions.start(programs, own())).await;

        let refused = match refused {
            Ok(_) => panic!("it was not refused: {why}"),
            Err(error) => error.to_string(),
        };

        assert!(refused.contains(why), "{refused}\nis not\n{why}");

        started.extensions.close().await;
    }
}

#[tokio::test]
async fn a_result_is_bounded_and_a_failure_is_the_models() {
    let started = extensions();
    let tools = json!({"tools": ["echo", "fail", "nothing", "strange", "picture"]});
    let programs = [program("fake", tools)];

    assert_eq!(
        started.run(&programs, "echo", json!({"a": 1})).await,
        Ok("clipped:{\"a\":1} in work".to_string())
    );

    assert_eq!(
        started.run(&programs, "fail", json!({})).await,
        Err("clipped:no such thing; try another".to_string())
    );

    assert_eq!(
        started.run(&programs, "nothing", json!({})).await,
        Err("the extension fake: no tool nothing".to_string())
    );

    assert_eq!(
        started.run(&programs, "strange", json!({})).await,
        Err("the extension fake: rumbo does not offer open_window to an extension".to_string())
    );

    // An image goes with a text that says what it is.
    let mut png = std::io::Cursor::new(Vec::new());

    image::DynamicImage::new_rgb8(4, 2)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();

    let offers = started.start(&programs).await;
    let args = json!({"png": STANDARD.encode(png.into_inner())});

    let shown = call(&offers, "picture", args.clone(), &Someone::default())
        .await
        .unwrap();

    assert_eq!(shown.images.len(), 1);
    assert_eq!(shown.images[0].data, args["png"]);
    assert_eq!(
        shown.text,
        "clipped:\n[image 1: png, 4×2]\n[image 2 could not be shown: it is not a PNG, JPEG, GIF, \
         or WebP image]"
    );

    started.extensions.close().await;
}

#[tokio::test]
async fn an_extension_is_kept_and_replaced_when_it_must_be() {
    let started = extensions();
    let tools = json!(["process", "die", "change", "echo"]);
    let programs = [program("fake", json!({"tools": tools}))];
    let process = || started.run(&programs, "process", json!({}));

    let first = process().await.unwrap();

    assert_eq!(process().await.unwrap(), first);

    // One that died is started again, also by a call of the same run.
    let offers = started.start(&programs).await;
    let nobody = Someone::default();

    assert_eq!(
        call(&offers, "die", json!({}), &nobody).await.unwrap_err(),
        "the extension fake: the extension process exited"
    );

    let second = call(&offers, "process", json!({}), &nobody)
        .await
        .unwrap()
        .text;

    assert_ne!(second, first);

    // One that says it changed is started again by the next run, and not by
    // a call of this one.
    let offers = started.start(&programs).await;

    call(&offers, "change", json!({}), &nobody).await.unwrap();
    call(&offers, "echo", json!({}), &nobody).await.unwrap();

    assert_eq!(
        call(&offers, "process", json!({}), &nobody)
            .await
            .unwrap()
            .text,
        second
    );

    let third = process().await.unwrap();

    assert_ne!(third, second);

    // So is one whose configuration changed.
    let changed = [program("fake", json!({"tools": tools, "more": 1}))];
    let fourth = started.run(&changed, "process", json!({})).await.unwrap();

    assert_ne!(fourth, third);

    // A run that declared the tools of one that was taken out meanwhile.
    let offers = started.start(&changed).await;

    started.start(&[]).await;

    assert_eq!(
        call(&offers, "echo", json!({}), &nobody).await.unwrap_err(),
        "the extension fake is no longer registered, so its tools are gone"
    );
}

#[tokio::test]
async fn an_extension_takes_the_place_of_a_tool_and_calls_rumbos_own() {
    let started = extensions();

    let programs = [Program {
        replaces: vec!["bash".to_string()],
        ..program("mine", json!({"tools": ["session", "bash"]}))
    }];

    let offers = started.start(&programs).await;

    assert_eq!(names(&offers), ["read", "bash", "session"]);

    let run = |name, args| started.run(&programs, name, args);

    assert_eq!(
        run("bash", json!({"command": "ls"})).await.unwrap(),
        "clipped:wrapped: rumbo's bash got {\"command\":\"ls\"} in work"
    );

    assert_eq!(
        run("bash", json!({"tool": "read"})).await.unwrap(),
        "clipped:wrapped: rumbo's read got {\"tool\":\"read\"} in work"
    );

    // A failure of rumbo's is a result the extension reads, which this one
    // passes on as a failure of its own.
    assert_eq!(
        run("bash", json!({"command": "fail"})).await.unwrap_err(),
        "clipped:wrapped: it failed; try something else"
    );

    assert_eq!(
        run("bash", json!({"tool": "write"})).await.unwrap_err(),
        "the extension mine: rumbo has no tool \"write\" in this run; it has bash, read"
    );

    assert_eq!(run("session", json!({})).await.unwrap(), "clipped:s1");

    started.extensions.close().await;
}

#[tokio::test]
async fn sections_are_told_bounded_and_one_that_is_not_said_is_left_out() {
    let started = extensions();
    let programs = [program(
        "fake",
        json!({"sections": ["once", "long", "here"]}),
    )];
    let offers = started.start(&programs).await;
    let told = soon(offers.sections(Path::new("work"), "s1", &CancellationToken::new())).await;

    assert_eq!(
        told[0],
        Told {
            name: "here".to_string(),
            text: Some("here in work of s1".to_string()),
        }
    );

    let long = told[1].text.as_deref().unwrap();

    assert!(long.len() < 8_100);
    assert!(long.ends_with("a line of the section\n[cut: this is the first 7985 of 21999 bytes]"));

    let told = soon(offers.sections(Path::new("work"), "s1", &CancellationToken::new())).await;

    assert_eq!(
        told[2],
        Told {
            name: "once".to_string(),
            text: None,
        }
    );

    assert!(
        started.said.lock().unwrap().contains(
            &"fake: did not say its section once, so the model is told what it was told last: not \
          again"
                .to_string()
        )
    );

    started.extensions.close().await;
}

#[tokio::test]
async fn an_extension_is_told_the_events_it_asked_for_in_order() {
    let started = extensions();
    let events = json!(["objective", "ended"]);

    let programs = [
        program("deaf", json!({"tools": ["echo"]})),
        program("fake", json!({"tools": ["heard"], "events": events})),
    ];

    let offers = started.start(&programs).await;

    for (kind, text) in [
        ("objective", "do it"),
        ("text", "not asked for"),
        ("ended", ""),
    ] {
        started
            .extensions
            .tell(kind, &json!({"type": kind, "text": text}));
    }

    // What is told goes before what is asked after it.
    let heard = call(&offers, "heard", json!({}), &Someone::default()).await;

    assert_eq!(heard.unwrap().text, "clipped:objective:do it ended:");

    started.extensions.close().await;
}

#[tokio::test]
async fn a_call_reaches_the_person_who_follows_the_run() {
    let started = extensions();
    let programs = [program("fake", json!({"tools": ["confirm"]}))];
    let offers = started.start(&programs).await;
    let there = Someone::answering("yes");

    assert_eq!(
        call(&offers, "confirm", json!({}), &there)
            .await
            .unwrap()
            .text,
        "clipped:the answer was \"yes\""
    );

    assert_eq!(there.shown(), ["about to do it", "asked go on? false"]);

    assert_eq!(
        call(&offers, "confirm", json!({}), &Someone::default())
            .await
            .unwrap_err(),
        "clipped:not done: the person declined"
    );

    started.extensions.close().await;
}

#[tokio::test]
async fn the_functions_of_an_extension_talk_with_the_person() {
    let started = extensions();

    started
        .start(&[
            program("zeta", json!({"tools": ["echo"]})),
            program("fake", json!({"functions": [{"name": "greet"}]})),
        ])
        .await;

    let offered = started.extensions.functions();

    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0].0, "fake");
    assert_eq!(offered[0].1[0].name, "greet");

    let there = Arc::new(Someone::answering("sesame"));
    let given = RawValue::from_string("{\"a\":1}".to_string()).unwrap();

    let answer = soon(
        started
            .extensions
            .invoke("fake", "greet", Some(&given), there.clone()),
    )
    .await
    .unwrap();

    assert_eq!(
        serde_json::from_str::<Value>(answer.get()).unwrap(),
        json!({
            "word": "sesame",
            "given": {"a": 1},
            "refused": "rumbo's tools are called from inside a call, which this is not",
        })
    );

    assert_eq!(there.shown(), ["hello", "asked the word true"]);

    let gone = started
        .extensions
        .invoke("gone", "greet", None, there)
        .await;

    assert!(
        gone.unwrap_err()
            .to_string()
            .contains("no longer registered")
    );

    started.extensions.close().await;
}
