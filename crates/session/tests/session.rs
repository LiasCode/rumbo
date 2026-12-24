//! Sessions on a disk: what is written, what it adds up to, and a run of
//! the core's loop recorded as it happens.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rumbo_core::{
    Block, CancellationToken, Conversation, Event, INTERRUPTED, Image, Loop, Message, Model,
    ModelError, Observer, OnText, Output, Request, Response, Role, RunError, Stop, Tool, ToolCall,
    ToolDef, ToolError, ToolResult, Work,
};
use rumbo_provider::{Listener, ProviderError, Report, Usage};
use rumbo_session::{
    Ending, New, NoteKind, Point, RESUMED, Record, Recorder, RunState, Said, Session, SessionError,
    Stamp, Store, Summary, System, Told, build, history, points, summarize,
};
use serde_json::{Value, json};
use tokio::sync::Notify;

fn new(dir: &str, title: &str) -> New {
    New {
        dir: dir.to_string(),
        title: title.to_string(),
        provider: "canned".to_string(),
        model: "small".to_string(),
        options: Some(json!({"effort": "high"})),
    }
}

fn system() -> System {
    System {
        text: "Be brief.".to_string(),
        tools: vec![Echo.def()],
    }
}

fn text(text: &str) -> Block {
    Block::text(text)
}

fn call(id: &str, args: &str) -> Block {
    Block::ToolCall(ToolCall {
        id: id.to_string(),
        name: "echo".to_string(),
        args: args.to_string(),
    })
}

/// The lines of a session's entries, as JSON.
fn lines(data: &Path, id: &str) -> Vec<Value> {
    std::fs::read_to_string(data.join("sessions").join(id).join("entries.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// A tool that answers with its arguments, or waits to be cancelled.
struct Echo;

#[async_trait]
impl Tool for Echo {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "echo".to_string(),
            description: "Answers with what it is given".to_string(),
            schema: json!({"type": "object"}),
        }
    }

    async fn run(&self, work: &Work<'_>, args: &str) -> Result<Output, ToolError> {
        if args.contains("wait") {
            work.cancel.cancelled().await;
        }

        Ok(args.into())
    }
}

/// A model that gives the answers it was given, in order, and reports what
/// each cost as a provider would.
struct Canned {
    answers: Mutex<Vec<Vec<Block>>>,
    listener: Arc<dyn Listener>,
}

#[async_trait]
impl Model for Canned {
    async fn respond(
        &self,
        _request: Request<'_>,
        _on_text: &mut OnText<'_>,
    ) -> Result<Response, ModelError> {
        let content = self.answers.lock().unwrap().remove(0);

        self.listener.report(Report::Answered {
            usage: Usage {
                input: 10,
                output: 5,
                cache_read: 100,
                cache_write: 20,
                context: None,
            },
            context_window: Some(200_000),
            took: Duration::from_millis(40),
        });

        Ok(Response {
            content,
            stop: Stop::End,
        })
    }
}

/// How a run of a test is stopped when one of its tools waits.
#[derive(Clone, Copy, PartialEq)]
enum Stopped {
    Never,
    /// It is cancelled, as a person cancels it.
    Cancelled,
    /// It is dropped where it is, as when its process dies.
    Killed,
}

/// Runs the loop on `conversation` with the answers given, recorded in
/// `session`.
async fn run(
    session: &Arc<Session>,
    conversation: &mut Conversation,
    answers: Vec<Vec<Block>>,
    stopped: Stopped,
) -> Result<(), RunError> {
    let cancel = CancellationToken::new();
    let waiting = Arc::new(Notify::new());

    let recorder = Arc::new(Recorder::new(
        session.clone(),
        Stamp {
            provider: "canned".to_string(),
            model: "small".to_string(),
            options: Some(json!({"effort": "high"})),
            max_tokens: None,
        },
        cancel.clone(),
    ));

    let agent_loop = Loop {
        model: Arc::new(Canned {
            answers: Mutex::new(answers),
            listener: recorder.clone(),
        }),
        tools: vec![Arc::new(Echo)],
        system: system().text,
        dir: std::env::temp_dir(),
        observer: Arc::new(Watching {
            recorder: recorder.clone(),
            cancel: (stopped == Stopped::Cancelled).then(|| cancel.clone()),
            waiting: waiting.clone(),
        }),
        inbox: None,
        asker: None,
        compactor: None,
        max_turns: None,
    };

    let ended = tokio::select! {
        ended = agent_loop.run(conversation, &cancel) => ended,
        _ = waiting.notified(), if stopped == Stopped::Killed => Err(RunError::Cancelled),
    };

    assert!(recorder.failed().is_none());

    ended
}

/// Passes on what the loop reports, and says when a tool that waits
/// starts, cancelling the run if it was given what to cancel.
struct Watching {
    recorder: Arc<Recorder>,
    cancel: Option<CancellationToken>,
    waiting: Arc<Notify>,
}

impl Observer for Watching {
    fn event(&self, event: Event<'_>) {
        self.recorder.event(event);

        if let Event::ToolStarted(call) = event
            && call.args.contains("wait")
        {
            self.waiting.notify_one();

            if let Some(cancel) = &self.cancel {
                cancel.cancel();
            }
        }
    }
}

#[test]
fn a_session_is_a_directory_a_person_can_read() {
    let data = tempfile::tempdir().unwrap();
    let store = Store::new(data.path());

    assert!(store.sessions(None).unwrap().is_empty());

    let session = store.create(new("/work", "fix the test")).unwrap();
    let id = session.info().id;
    let dir = data.path().join("sessions").join(&id);

    assert_eq!(id.len(), 8);
    assert!(id.chars().all(|digit| digit.is_ascii_hexdigit()));

    let described: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("session.json")).unwrap()).unwrap();

    assert_eq!(described["dir"], "/work");
    assert_eq!(described["title"], "fix the test");
    assert_eq!(described["provider"], "canned");
    assert_eq!(described["model"], "small");
    assert_eq!(described["options"], json!({"effort": "high"}));
    assert!(described.get("parent").is_none());

    session
        .append(Record::User(Said {
            text: "go".to_string(),
            files: vec!["a.png".to_string()],
            ..Said::default()
        }))
        .unwrap();

    session
        .finish(&Ending::Failed("no model".to_string()))
        .unwrap();

    let written = lines(data.path(), &id);

    assert_eq!(written[0]["seq"], 1);
    assert_eq!(written[0]["kind"], "user");
    assert_eq!(
        written[0]["payload"],
        json!({"text": "go", "files": ["a.png"]})
    );
    assert_eq!(written[1]["seq"], 2);
    assert_eq!(written[1]["kind"], "note");
    assert_eq!(
        written[1]["payload"],
        json!({"type": "failed", "text": "no model"})
    );

    // Read back, it is what was written.
    let info = store.session(&id).unwrap();
    let entries = store.entries(&id).unwrap();

    assert_eq!(
        (info.dir.as_str(), info.title.as_str()),
        ("/work", "fix the test")
    );
    assert_eq!(info.options, Some(json!({"effort": "high"})));
    assert_eq!(entries.len(), 2);
    assert_eq!(info.used, entries[1].time);
    assert!(matches!(&entries[1].record, Record::Note(note) if note.kind == NoteKind::Failed));
}

#[test]
fn a_session_is_one_process_s_at_a_time() {
    let data = tempfile::tempdir().unwrap();
    let store = Store::new(data.path());
    let session = store.create(new("/work", "")).unwrap();
    let id = session.info().id;

    assert!(matches!(store.open(&id), Err(SessionError::Locked(_))));
    assert!(store.in_use(&id).unwrap());

    drop(session);

    assert!(!store.in_use(&id).unwrap());
    assert!(store.open(&id).is_ok());

    // A name that could be anything but a session is none.
    assert!(matches!(
        store.open("../etc"),
        Err(SessionError::NotFound(_))
    ));
    assert!(matches!(
        store.open("0000aaaa"),
        Err(SessionError::NotFound(_))
    ));
    assert!(!store.in_use("0000aaaa").unwrap());
}

#[test]
fn a_session_no_process_holds_can_be_deleted() {
    let data = tempfile::tempdir().unwrap();
    let store = Store::new(data.path());
    let session = store.create(new("/work", "")).unwrap();
    let other = store.create(new("/work", "")).unwrap().info().id;
    let id = session.info().id;

    assert!(matches!(store.delete(&id), Err(SessionError::Locked(_))));
    assert!(store.session(&id).is_ok());

    drop(session);
    store.delete(&id).unwrap();

    assert!(matches!(store.delete(&id), Err(SessionError::NotFound(_))));
    assert_eq!(store.sessions(None).unwrap()[0].id, other);

    // Nothing of it is left.
    let left = std::fs::read_dir(data.path().join("sessions")).unwrap();

    assert_eq!(left.count(), 1);
}

#[test]
fn a_session_says_how_its_last_run_ended() {
    let data = tempfile::tempdir().unwrap();
    let store = Store::new(data.path());
    let session = store.create(new("/work", "")).unwrap();
    let state = || summarize(&session.entries().unwrap()).state;

    assert_eq!(state(), RunState::New);

    for (ending, ended) in [
        (Ending::Done, RunState::Done),
        (Ending::Failed("no".to_string()), RunState::Failed),
        (Ending::Cancelled, RunState::Cancelled),
    ] {
        session.begin(&system(), Vec::new(), "go", &[]).unwrap();

        assert_eq!(state(), RunState::Interrupted);

        session.finish(&ending).unwrap();

        assert_eq!(state(), ended);
    }

    session.resume(&system(), Vec::new()).unwrap();

    assert_eq!(state(), RunState::Interrupted);
}

#[test]
fn what_a_session_is_can_change_while_it_is_held() {
    let data = tempfile::tempdir().unwrap();
    let store = Store::new(data.path());
    let session = store.create(new("/work", "fix the test")).unwrap();
    let before = session.info();

    session.rename("the flaky test").unwrap();
    session
        .choose("other", "big", Some(&json!({"budget": 3})))
        .unwrap();

    let info = session.info();

    assert_eq!(info, store.session(&before.id).unwrap());
    assert_eq!(
        (info.title.as_str(), info.provider.as_str()),
        ("the flaky test", "other")
    );
    assert_eq!(info.model, "big");
    assert_eq!(info.options, Some(json!({"budget": 3})));
    assert_eq!((&info.dir, info.created), (&before.dir, before.created));

    // A title another process gave it meanwhile is not lost.
    let file = data
        .path()
        .join("sessions")
        .join(&before.id)
        .join("session.json");

    let retitled = std::fs::read_to_string(&file)
        .unwrap()
        .replace("the flaky test", "from elsewhere");

    std::fs::write(&file, retitled).unwrap();
    session.choose("other", "small", None).unwrap();

    let info = session.info();

    assert_eq!(
        (info.title.as_str(), info.model.as_str(), info.options),
        ("from elsewhere", "small", None)
    );
}

#[test]
fn a_branch_is_a_session_with_a_copy_of_another_up_to_a_point() {
    let data = tempfile::tempdir().unwrap();
    let store = Store::new(data.path());
    let session = store.create(new("/work", "fix the test")).unwrap();
    let id = session.info().id;

    for objective in ["first", "second"] {
        session
            .begin(&system(), Vec::new(), objective, &[])
            .unwrap();
        session.finish(&Ending::Done).unwrap();
    }

    let found = points(&session.entries().unwrap());

    assert_eq!(
        found,
        [
            Point {
                seq: 2,
                text: "first".to_string()
            },
            Point {
                seq: 4,
                text: "second".to_string()
            },
        ]
    );

    // The other is held meanwhile, and is left as it is.
    let branch = store.branch(&id, found[1].seq - 1).unwrap();

    assert_ne!(branch.id, id);
    assert_eq!(branch.title, "Branch fix the test");
    assert_eq!(branch.parent.as_deref(), Some(id.as_str()));
    assert_eq!(branch.parent_seq, Some(3));
    assert_eq!(
        (branch.dir.as_str(), branch.model.as_str()),
        ("/work", "small")
    );
    assert_eq!(branch.options, Some(json!({"effort": "high"})));
    assert_eq!(lines(data.path(), &branch.id), lines(data.path(), &id)[..3]);
    assert_eq!(lines(data.path(), &id).len(), 5);

    // It goes on by itself, from the number it was left at.
    let opened = store.open(&branch.id).unwrap();

    opened.begin(&system(), Vec::new(), "instead", &[]).unwrap();

    assert_eq!(lines(data.path(), &branch.id)[3]["seq"], 4);

    // A branch of a branch is not called one twice.
    let again = store.branch(&branch.id, 4).unwrap();

    assert_eq!(again.title, "Branch fix the test");
    assert!(matches!(
        store.branch("0000aaaa", 1),
        Err(SessionError::NotFound(_))
    ));
}

#[test]
fn sessions_are_listed_by_directory_most_recently_used_first() {
    let data = tempfile::tempdir().unwrap();
    let store = Store::new(data.path());

    let said = |text: &str| Record::User(text.into());

    let first = store.create(new("/work", "first")).unwrap();
    let second = store.create(new("/work", "second")).unwrap();
    let other = store.create(new("/other", "other")).unwrap();

    second.append(said("fix it")).unwrap();
    std::thread::sleep(Duration::from_millis(5));
    other.append(said("elsewhere")).unwrap();
    std::thread::sleep(Duration::from_millis(5));
    first.append(said("fix it")).unwrap();
    first.append(Record::Steer("and the tests".into())).unwrap();

    let titles = |dir: Option<&str>| -> Vec<String> {
        let sessions = store.sessions(dir).unwrap();

        sessions.into_iter().map(|session| session.title).collect()
    };

    assert_eq!(titles(Some("/work")), ["first", "second"]);
    assert_eq!(titles(None), ["first", "other", "second"]);
    assert!(titles(Some("/nowhere")).is_empty());

    // What was asked there, each once, the last said first.
    assert_eq!(
        store.recall("/work", 10).unwrap(),
        ["and the tests", "fix it"]
    );
    assert_eq!(store.recall("/work", 1).unwrap(), ["and the tests"]);
    assert_eq!(store.recall("/other", 10).unwrap(), ["elsewhere"]);
}

#[test]
fn a_line_a_process_died_writing_is_no_entry() {
    let data = tempfile::tempdir().unwrap();
    let store = Store::new(data.path());
    let session = store.create(new("/work", "")).unwrap();
    let id = session.info().id;
    let path = data.path().join("sessions").join(&id).join("entries.jsonl");

    session.finish(&Ending::Cancelled).unwrap();
    drop(session);

    let whole = std::fs::read_to_string(&path).unwrap();

    std::fs::write(&path, format!("{whole}{{\"seq\":2,\"time\":\"2026-")).unwrap();

    assert_eq!(store.entries(&id).unwrap().len(), 1);

    // A write can stop in the middle of a UTF-8 character, too.
    let mut torn = whole.as_bytes().to_vec();
    torn.extend_from_slice(b"{\"seq\":2,\"text\":\"\xc3");
    std::fs::write(&path, &torn).unwrap();

    assert_eq!(store.log(&id).unwrap(), whole);
    assert_eq!(store.entries(&id).unwrap().len(), 1);
    let branch = store.branch(&id, 1).unwrap();
    assert_eq!(store.log(&branch.id).unwrap(), whole);
    assert_eq!(std::fs::read(&path).unwrap(), torn);

    // The next entry starts a line of its own.
    let session = store.open(&id).unwrap();
    let next = session
        .finish(&Ending::Done)
        .map(|()| session.entries().unwrap());

    assert_eq!(
        next.unwrap()
            .iter()
            .map(|entry| entry.seq)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(std::fs::read_to_string(&path).unwrap().starts_with(&whole));

    // A line that is whole and is no entry is told, with where it is.
    drop(session);
    std::fs::write(&path, format!("{whole}{{\"seq\":2}}\n")).unwrap();

    let Err(SessionError::Unreadable { why, .. }) = store.entries(&id) else {
        panic!("a line that is no entry was read as one");
    };

    assert!(why.starts_with("line 2: "), "{why}");

    // Invalid UTF-8 in a complete line must not be silently discarded.
    torn.push(b'\n');
    std::fs::write(&path, &torn).unwrap();
    assert!(matches!(
        store.open(&id),
        Err(SessionError::Unreadable { .. })
    ));
    assert_eq!(std::fs::read(&path).unwrap(), torn);
}

#[tokio::test]
async fn a_run_is_recorded_as_it_happens() {
    let data = tempfile::tempdir().unwrap();
    let store = Store::new(data.path());
    let session = Arc::new(store.create(new("/work", "")).unwrap());
    let id = session.info().id;

    let mut conversation = session
        .begin(&system(), Vec::new(), "say hi", &["notes.txt".to_string()])
        .unwrap();

    let answers = vec![
        vec![text("Let me see"), call("1", r#"{"word":  "hi"}"#)],
        vec![text("hi")],
    ];

    run(&session, &mut conversation, answers, Stopped::Never)
        .await
        .unwrap();
    session.finish(&Ending::Done).unwrap();

    let written = lines(data.path(), &id);
    let kinds: Vec<_> = written
        .iter()
        .map(|line| line["kind"].as_str().unwrap())
        .collect();

    assert_eq!(
        kinds,
        [
            "system",
            "user",
            "assistant",
            "tool_result",
            "assistant",
            "note"
        ]
    );

    // An answer is written as the provider protocol writes one, with the
    // arguments of a call as the model wrote them.
    let answer = &written[2]["payload"];

    assert_eq!(
        answer["message"],
        json!({"role": "assistant", "content": [
            {"type": "text", "text": "Let me see"},
            {"type": "tool_call", "id": "1", "name": "echo", "args": {"word": "hi"}}]})
    );

    assert_eq!(answer["stop"], "tool_calls");
    assert_eq!(
        answer["usage"],
        json!({"input": 10, "output": 5, "cache_read": 100, "cache_write": 20})
    );
    assert_eq!(answer["provider"], "canned");
    assert_eq!(answer["model"], "small");
    assert_eq!(answer["options"], json!({"effort": "high"}));
    assert_eq!(answer["window"], 200_000);
    assert_eq!(answer["duration_ms"], 40);
    assert_eq!(written[4]["payload"]["stop"], "end");

    let result = &written[3]["payload"];

    assert_eq!(
        (&result["id"], &result["name"]),
        (&json!("1"), &json!("echo"))
    );
    assert_eq!(result["text"], r#"{"word":  "hi"}"#);

    // The entries add up to the conversation the loop ended with, to the
    // byte, so what the model is sent next is what it was sent before.
    let state = session.state().unwrap();

    assert_eq!(state.conversation.messages(), conversation.messages());
    assert_eq!(state.system, system());
    assert_eq!(state.objective.unwrap().files, ["notes.txt"]);
    assert_eq!(
        (state.unfinished, state.tokens, state.window),
        (false, 135, Some(200_000))
    );

    assert_eq!(
        state.conversation.messages()[0],
        Message {
            role: Role::User,
            content: vec![text("say hi\n\n[file given: notes.txt]")],
        }
    );

    // The same system prompt is not recorded again, and a run that
    // finished has nothing to continue.
    session
        .begin(&system(), Vec::new(), "and again", &[])
        .unwrap();

    assert_eq!(lines(data.path(), &id).last().unwrap()["kind"], "user");
    assert_eq!(lines(data.path(), &id).len(), 7);

    session.finish(&Ending::Done).unwrap();

    assert!(matches!(
        session.resume(&system(), Vec::new()),
        Err(SessionError::NothingToResume)
    ));
}

#[tokio::test]
async fn a_run_that_was_stopped_is_resumed_where_it_stopped() {
    let data = tempfile::tempdir().unwrap();
    let store = Store::new(data.path());
    let session = Arc::new(store.create(new("/work", "")).unwrap());

    let mut conversation = session
        .begin(&system(), Vec::new(), "wait for it", &[])
        .unwrap();
    let answers = vec![vec![call("1", r#"{"wait": true}"#), call("2", "{}")]];
    let ended = run(&session, &mut conversation, answers, Stopped::Cancelled).await;

    assert!(matches!(ended, Err(RunError::Cancelled)));

    session.finish(&Ending::Cancelled).unwrap();

    assert!(session.state().unwrap().unfinished);

    // Another process continues it: the call that never got a result is
    // closed with one that says so, and the model is told what happened.
    let id = session.info().id;

    drop(session);

    let session = Arc::new(store.open(&id).unwrap());
    let mut conversation = session.resume(&system(), Vec::new()).unwrap();
    let last = conversation.messages().last().unwrap().clone();

    assert_eq!(last.role, Role::User);
    assert_eq!(last.content.last(), Some(&text(RESUMED)));

    let interrupted = last.content.iter().any(|block| {
        matches!(block, Block::ToolResult(ToolResult { id, text, is_error: true, .. }) if id == "2" && text == INTERRUPTED)
    });

    assert!(interrupted, "{last:?}");

    run(
        &session,
        &mut conversation,
        vec![vec![text("done now")]],
        Stopped::Never,
    )
    .await
    .unwrap();

    session.finish(&Ending::Done).unwrap();

    let state = session.state().unwrap();

    assert!(!state.unfinished);
    assert_eq!(state.conversation.messages(), conversation.messages());
    assert_eq!(state.objective.unwrap().text, "wait for it");
}

#[tokio::test]
async fn a_history_tells_a_session_as_its_runs_told_it() {
    let data = tempfile::tempdir().unwrap();
    let store = Store::new(data.path());
    let session = Arc::new(store.create(new("/work", "")).unwrap());

    let mut conversation = session.begin(&system(), Vec::new(), "say hi", &[]).unwrap();

    let answers = vec![
        vec![text("Let me see"), call("1", r#"{"word": "hi"}"#)],
        vec![call("2", r#"{"wait": true}"#)],
    ];

    let recorder = Recorder::new(session.clone(), Stamp::default(), CancellationToken::new());

    recorder.report(Report::Retrying {
        error: &ProviderError::Transient("overloaded".to_string()),
        wait: Duration::from_secs(2),
    });

    let steer = Said {
        text: "in English".to_string(),
        files: vec!["words.txt".to_string()],
        ..Said::default()
    };

    recorder.event(Event::Steered(&steer));

    let _ = run(&session, &mut conversation, answers, Stopped::Killed).await;

    // The second call never got a result: its run was killed.
    let entries: Vec<_> = session.entries().unwrap().into_iter().take(6).collect();
    let usage = Usage {
        input: 10,
        output: 5,
        cache_read: 100,
        cache_write: 20,
        context: None,
    };

    assert_eq!(
        history(&entries),
        [
            Told::Objective("say hi".into()),
            Told::Log("request failed (overloaded); retrying in 2 s".to_string()),
            Told::Steer(steer),
            Told::Text("Let me see".to_string()),
            Told::Turn {
                usage,
                context: 135,
                window: Some(200_000)
            },
            Told::ToolStarted {
                name: "echo".to_string(),
                args: r#"{"word": "hi"}"#.to_string()
            },
            Told::ToolFinished {
                name: "echo".to_string(),
                result: r#"{"word": "hi"}"#.to_string(),
                failed: false
            },
        ]
    );

    session
        .finish(&Ending::Failed("the disk is full".to_string()))
        .unwrap();

    let entries = session.entries().unwrap();

    assert_eq!(
        summarize(&entries),
        Summary {
            state: RunState::Failed,
            requests: 2,
            spent: Usage {
                input: 20,
                output: 10,
                cache_read: 200,
                cache_write: 40,
                context: None,
            }
        }
    );

    let told = history(&entries);

    assert!(matches!(
        &told[told.len() - 4..],
        [
            Told::Turn { .. },
            Told::Log(miss),
            Told::ToolStarted { args, .. },
            Told::Ended { ending: Ending::Failed(why), took: Some(_) },
        ] if args == r#"{"wait": true}"# && why == "the disk is full"
            // Each request wrote 20 tokens that the next one did not read.
            && miss.starts_with("cache miss: the provider read 100 of the 120 tokens")
    ));
}

/// A session as the rumbo written in Go left one, with what this one does
/// not write: ambient context, images, and a compaction.
const WRITTEN_IN_GO: &str = r#"{"seq":1,"time":"2026-11-24T10:02:11.120Z","kind":"system","payload":{"text":"You are an agent.","tools":[{"name":"bash","description":"Run a command","schema":{"type":"object"}}]}}
{"seq":2,"time":"2026-11-24T10:02:11.125Z","kind":"context","payload":{"sections":[{"name":"environment","text":"os: linux\n"},{"name":"instructions","text":"Be brief."}]}}
{"seq":3,"time":"2026-11-24T10:02:11.130Z","kind":"user","payload":{"text":"what is this","files":["shot.png"],"images":[{"media_type":"image/png","data":"aGk="}]}}
{"seq":4,"time":"2026-11-24T10:02:13.000Z","kind":"assistant","payload":{"message":{"role":"assistant","content":[{"type":"opaque","data":{"thinking":"hm"}},{"type":"text","text":"Looking"},{"type":"tool_call","id":"t1","name":"bash","args":{"command":"ls"}}]},"stop":"tool_calls","usage":{"input":900,"output":40,"cache_read":0,"cache_write":0},"provider":"anthropic","model":"claude-opus-5-5","window":200000,"duration_ms":1870,"version":"0.14.0"}}
{"seq":5,"time":"2026-11-24T10:02:13.500Z","kind":"tool_result","payload":{"id":"t1","name":"bash","text":"a.txt","images":[{"media_type":"image/png","data":"aGk="}],"duration_ms":12}}
{"seq":6,"time":"2026-11-24T10:02:14.000Z","kind":"context","payload":{"sections":[{"name":"instructions","text":""}]}}
{"seq":7,"time":"2026-11-24T10:02:15.000Z","kind":"note","payload":{"type":"cancelled"}}
{"seq":8,"time":"2026-11-24T10:03:00.000Z","kind":"compaction","payload":{"prompt":"Summarize.","text":"They asked what a screenshot is.","images":[{"media_type":"image/png","data":"aGk="}],"usage":{"input":950,"output":30,"cache_read":0,"cache_write":0},"provider":"anthropic","model":"claude-opus-5-5"}}
{"seq":9,"time":"2026-11-24T10:03:01.000Z","kind":"harness","payload":{"text":"go on"}}
"#;

/// The picture the session written in Go has wherever one can be.
fn picture() -> Image {
    Image {
        media_type: "image/png".to_string(),
        data: "aGk=".to_string(),
    }
}

#[test]
fn a_session_written_in_go_is_read() {
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("sessions").join("4cf0261c");

    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("entries.jsonl"), WRITTEN_IN_GO).unwrap();

    std::fs::write(
        dir.join("session.json"),
        r#"{
  "dir": "/home/me/project",
  "title": "what is this",
  "provider": "anthropic",
  "model": "claude-opus-5-5",
  "parent": "517cc41a",
  "parent_seq": 3,
  "created_at": "2026-11-24T10:02:11.100Z"
}
"#,
    )
    .unwrap();

    let store = Store::new(data.path());
    let info = store.session("4cf0261c").unwrap();
    let entries = store.entries("4cf0261c").unwrap();

    assert_eq!(store.summary(&info.id).unwrap(), summarize(&entries));
    let mut log = Vec::new();
    let written = store.write_log(&info.id, &mut log).unwrap();
    assert_eq!(written, WRITTEN_IN_GO.len() as u64);
    assert_eq!(log, WRITTEN_IN_GO.as_bytes());

    assert_eq!(info.title, "what is this");
    assert_eq!(
        (info.parent.as_deref(), info.parent_seq),
        (Some("517cc41a"), Some(3))
    );
    assert_eq!(store.sessions(Some("/home/me/project")).unwrap().len(), 1);
    assert_eq!(entries.len(), 9);

    // Before the compaction: the context as the model read it, the files
    // named, and the answer as it was.
    let before = build(&entries[..7]);
    let messages = before.conversation.messages();

    assert_eq!(
        messages[0].content,
        [
            text(
                "<context name=\"environment\">\nos: linux\n</context>\n\n<context name=\"instructions\">\nBe brief.\n</context>"
            ),
            Block::Text {
                text: "what is this\n\n[file given: shot.png]".to_string(),
                images: vec![picture()],
            },
        ]
    );

    assert_eq!(
        messages[1].content,
        [
            Block::Opaque {
                data: json!({"thinking": "hm"})
            },
            text("Looking"),
            Block::ToolCall(ToolCall {
                id: "t1".to_string(),
                name: "bash".to_string(),
                args: r#"{"command":"ls"}"#.to_string()
            }),
        ]
    );

    assert!(matches!(
        &messages[2].content[0],
        Block::ToolResult(result) if result.images == [picture()]
    ));

    assert_eq!(
        messages[2].content[1],
        text("<context name=\"instructions\" removed=\"true\"/>")
    );
    assert_eq!(
        (before.unfinished, before.tokens, before.window),
        (true, 940, Some(200_000))
    );

    // After it the conversation starts over: the context still in force,
    // then the summary, then what came since.
    let after = build(&entries);

    assert_eq!(
        after.conversation.messages(),
        [Message {
            role: Role::User,
            content: vec![
                text("<context name=\"environment\">\nos: linux\n</context>"),
                Block::Text {
                    text: "They asked what a screenshot is.".to_string(),
                    images: vec![picture()],
                },
                text("go on"),
            ],
        }]
    );

    assert_eq!(after.tokens, 0);

    let told = history(&entries);

    assert_eq!(
        told[0],
        Told::Context {
            sections: vec!["environment".to_string(), "instructions".to_string()]
        }
    );
    assert!(matches!(&told[1], Told::Objective(said) if said.files == ["shot.png"]));

    assert!(matches!(
        told[told.len() - 3],
        Told::Ended { ending: Ending::Cancelled, took: Some(took) } if took == Duration::from_millis(3880)
    ));

    // It goes on from where it was left.
    let session = store.open("4cf0261c").unwrap();

    assert_eq!(
        session
            .finish(&Ending::Done)
            .map(|()| session.entries().unwrap().len())
            .unwrap(),
        10
    );
    assert_eq!(lines(data.path(), "4cf0261c")[9]["seq"], 10);
}
