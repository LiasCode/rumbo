use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rumbo_core::tools::Tools;
use rumbo_core::{
    Asker, Block, CancellationToken, Compactor, Conversation, Event, INTERRUPTED, Image, Inbox,
    Loop, Message, Model, ModelError, Observer, OnText, Output, Request, Response, Role, RunError,
    Said, Stop, Tool, ToolCall, ToolDef, ToolError, ToolResult, Work,
};
use serde_json::json;

/// A model that answers with what it was given to say, in order, and keeps
/// the conversations it was asked to answer.
#[derive(Default)]
struct Script {
    responses: Mutex<VecDeque<Response>>,
    requests: Mutex<Vec<Vec<Message>>>,
    /// Whether it tells its text as it is written.
    streams: bool,
    /// What the user says while it writes the answer with that number.
    steers: Mutex<Vec<(usize, &'static str)>>,
    inbox: Arc<Heard>,
}

impl Script {
    fn new(responses: Vec<Response>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            ..Self::default()
        }
    }

    fn requests(&self) -> Vec<Vec<Message>> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl Model for Script {
    async fn respond(
        &self,
        request: Request<'_>,
        on_text: &mut OnText<'_>,
    ) -> Result<Response, ModelError> {
        let number = {
            let mut requests = self.requests.lock().unwrap();

            requests.push(request.messages.to_vec());

            requests.len()
        };

        for (at, text) in self.steers.lock().unwrap().iter() {
            if *at == number {
                self.inbox.say(text);
            }
        }

        let Some(response) = self.responses.lock().unwrap().pop_front() else {
            return Err("the script has nothing left to answer".into());
        };

        if self.streams {
            for block in &response.content {
                if let Block::Text { text, .. } = block {
                    on_text(text);
                }
            }
        }

        Ok(response)
    }
}

/// What the user says to a run.
#[derive(Default)]
struct Heard(Mutex<Vec<Said>>);

impl Heard {
    fn say(&self, text: &str) {
        self.0.lock().unwrap().push(text.into());
    }
}

impl Inbox for Heard {
    fn take(&self) -> Vec<Said> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

/// Keeps what a run reported, one line an event.
#[derive(Default)]
struct Seen(Mutex<Vec<String>>);

impl Seen {
    fn lines(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

impl Observer for Seen {
    fn event(&self, event: Event<'_>) {
        let line = match event {
            Event::Text(text) => format!("text: {text}"),
            Event::Answered { stop, .. } => format!("answered: {stop:?}"),
            Event::ToolStarted(call) => format!("started: {}", call.name),
            Event::ToolFinished { call, result, .. } => {
                format!("finished: {} {}", call.name, !result.is_error)
            }
            Event::ToolProgress { call, text } => format!("progress: {} {text}", call.name),
            Event::Steered(said) => format!("steered: {}", said.text),
            Event::Told(_) => "told".to_string(),
            Event::Notice(_) => "notice".to_string(),
        };

        self.0.lock().unwrap().push(line);
    }
}

/// A tool that works until it is cancelled.
struct Wait;

#[async_trait]
impl Tool for Wait {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "wait".to_string(),
            description: "Wait.".to_string(),
            schema: json!({"type": "object"}),
        }
    }

    async fn run(&self, work: &Work<'_>, _args: &str) -> Result<Output, ToolError> {
        work.cancel.cancelled().await;

        Err(ToolError::new("cancelled"))
    }
}

/// A tool that says what it does, asks before it does it, and shows a
/// picture.
struct Photo;

#[async_trait]
impl Tool for Photo {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "photo".to_string(),
            description: "Take a photo.".to_string(),
            schema: json!({"type": "object"}),
        }
    }

    async fn run(&self, work: &Work<'_>, _args: &str) -> Result<Output, ToolError> {
        work.person.tell("focusing");

        let what = work
            .person
            .ask("Of what?", false)
            .await
            .map_err(ToolError::new)?;

        Ok(Output {
            text: format!("[a photo of {what}]"),
            images: vec![picture()],
        })
    }
}

fn picture() -> Image {
    Image {
        media_type: "image/png".to_string(),
        data: "AA==".to_string(),
    }
}

/// A person who answers every question with the same words.
struct Answers(&'static str);

#[async_trait]
impl Asker for Answers {
    async fn ask(&self, call: &ToolCall, question: &str, _secret: bool) -> Result<String, String> {
        Ok(format!("{} ({} asked {question})", self.0, call.name))
    }
}

fn text(text: &str) -> Block {
    Block::text(text)
}

fn call(id: &str, name: &str, args: serde_json::Value) -> Block {
    Block::ToolCall(ToolCall {
        id: id.to_string(),
        name: name.to_string(),
        args: args.to_string(),
    })
}

fn result(id: &str, text: &str, is_error: bool) -> Block {
    Block::ToolResult(ToolResult {
        id: id.to_string(),
        text: text.to_string(),
        is_error,
        ..ToolResult::default()
    })
}

fn ended(content: Vec<Block>) -> Response {
    Response {
        content,
        stop: Stop::End,
    }
}

fn cut(content: Vec<Block>) -> Response {
    Response {
        content,
        stop: Stop::Cut,
    }
}

fn user(content: Vec<Block>) -> Message {
    Message {
        role: Role::User,
        content,
    }
}

fn assistant(content: Vec<Block>) -> Message {
    Message {
        role: Role::Assistant,
        content,
    }
}

struct Run {
    agent_loop: Loop,
    model: Arc<Script>,
    seen: Arc<Seen>,
    conversation: Conversation,
    // Kept so the directory lasts as long as the run.
    _dir: tempfile::TempDir,
}

/// What a run of `model` on `objective` needs, with rumbo's own tools.
fn run_of(model: Script, objective: &str) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(model);
    let seen = Arc::new(Seen::default());
    let mut tools = Tools::new().all();

    tools.push(Arc::new(Wait));
    tools.push(Arc::new(Photo));

    let agent_loop = Loop {
        model: model.clone(),
        tools,
        system: "Be brief.".to_string(),
        dir: dir.path().to_path_buf(),
        observer: seen.clone(),
        inbox: Some(model.inbox.clone()),
        asker: None,
        compactor: None,
        max_turns: None,
    };

    let mut conversation = Conversation::new();

    conversation.say(objective);

    Run {
        agent_loop,
        model,
        seen,
        conversation,
        _dir: dir,
    }
}

#[tokio::test]
async fn a_call_reaches_the_person_and_shows_the_model_pictures() {
    let script = || {
        Script::new(vec![
            ended(vec![call("1", "photo", json!({}))]),
            ended(vec![text("Done.")]),
        ])
    };

    let mut run = run_of(script(), "look");

    run.agent_loop.asker = Some(Arc::new(Answers("a cat")));
    run.agent_loop
        .run(&mut run.conversation, &CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(
        run.model.requests()[1].last().unwrap().content,
        [Block::ToolResult(ToolResult {
            id: "1".to_string(),
            text: "[a photo of a cat (photo asked Of what?)]".to_string(),
            images: vec![picture()],
            ..ToolResult::default()
        })]
    );
    assert!(
        run.seen
            .lines()
            .contains(&"progress: photo focusing".to_string())
    );

    // Without a person to ask, the call is told so.
    let mut run = run_of(script(), "look");

    run.agent_loop
        .run(&mut run.conversation, &CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(
        run.model.requests()[1].last().unwrap().content,
        [result("1", "there is nobody to ask", true)]
    );
}

/// Leaves of a conversation only what the user said last, when a request
/// with it failed.
#[derive(Default)]
struct Shorter {
    looked: Mutex<usize>,
    said: Mutex<Vec<Vec<Said>>>,
}

#[async_trait]
impl Compactor for Shorter {
    async fn compact(&self, _conversation: &mut Conversation) -> Result<(), ModelError> {
        *self.looked.lock().unwrap() += 1;

        Ok(())
    }

    async fn recover(
        &self,
        conversation: &mut Conversation,
        _error: &ModelError,
        said: &[Said],
    ) -> Result<bool, ModelError> {
        self.said.lock().unwrap().push(said.to_vec());

        *conversation = Conversation::new();
        conversation.say("[a summary]");

        for said in said {
            conversation.say(said.clone());
        }

        Ok(true)
    }
}

#[tokio::test]
async fn a_request_that_does_not_fit_is_sent_again_shorter_once() {
    // The script fails once it has nothing left to answer, which is every
    // request from the third on.
    let model = Script::new(vec![
        ended(vec![call("1", "read", json!({"path": "a.txt"}))]),
        ended(vec![text("Done.")]),
    ]);

    model.steers.lock().unwrap().push((2, "and b.txt"));

    let mut run = run_of(model, "read a.txt");
    let shorter = Arc::new(Shorter::default());

    run.agent_loop.compactor = Some(shorter.clone());

    let ended = run
        .agent_loop
        .run(&mut run.conversation, &CancellationToken::new())
        .await;

    assert!(matches!(ended, Err(RunError::Model(_))), "{ended:?}");

    let requests = run.model.requests();

    assert_eq!(requests.len(), 4);
    assert_eq!(
        requests[3],
        [user(vec![text("[a summary]"), text("and b.txt")])]
    );
    assert_eq!(*shorter.looked.lock().unwrap(), 4);
    assert_eq!(*shorter.said.lock().unwrap(), [[Said::from("and b.txt")]]);
}

#[tokio::test]
async fn a_run_calls_tools_until_the_model_stops() {
    let model = Script::new(vec![
        ended(vec![
            text("Writing it."),
            call(
                "1",
                "write",
                json!({"path": "hello.txt", "content": "hello"}),
            ),
        ]),
        ended(vec![call("2", "read", json!({"path": "hello.txt"}))]),
        ended(vec![text("Done.")]),
    ]);

    let mut run = run_of(model, "write hello");

    run.agent_loop
        .run(&mut run.conversation, &CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(
        std::fs::read_to_string(run.agent_loop.dir.join("hello.txt")).unwrap(),
        "hello"
    );

    assert_eq!(
        run.conversation.messages(),
        [
            user(vec![text("write hello")]),
            assistant(vec![
                text("Writing it."),
                call(
                    "1",
                    "write",
                    json!({"path": "hello.txt", "content": "hello"})
                ),
            ]),
            user(vec![result("1", "wrote hello.txt (1 lines)", false)]),
            assistant(vec![call("2", "read", json!({"path": "hello.txt"}))]),
            user(vec![result("2", "hello", false)]),
            assistant(vec![text("Done.")]),
        ]
    );

    // Every request is the one before with what happened since, which is
    // what lets whoever answers keep the start of it.
    let requests = run.model.requests();

    assert_eq!(requests.len(), 3);

    for (index, request) in requests.iter().enumerate() {
        assert_eq!(request, &run.conversation.messages()[..index * 2 + 1]);
    }

    assert_eq!(
        run.seen.lines(),
        [
            "text: Writing it.",
            "answered: End",
            "started: write",
            "finished: write true",
            "answered: End",
            "started: read",
            "finished: read true",
            "text: Done.",
            "answered: End",
        ]
    );
}

#[tokio::test]
async fn a_call_that_cannot_run_is_answered_with_its_error() {
    let unreadable = ToolCall {
        id: "2".to_string(),
        name: "read".to_string(),
        args: "{\"path\": ".to_string(),
    };

    let model = Script::new(vec![
        ended(vec![
            call("1", "fly", json!({})),
            Block::ToolCall(unreadable),
            call("3", "read", json!({"path": "missing.txt"})),
        ]),
        ended(vec![text("I see.")]),
    ]);

    let mut run = run_of(model, "go");

    run.agent_loop
        .run(&mut run.conversation, &CancellationToken::new())
        .await
        .unwrap();

    let Block::ToolResult(missing) = &run.conversation.messages()[2].content[2] else {
        panic!("the third call has no result");
    };

    assert!(missing.is_error && missing.text.starts_with("missing.txt: "));

    assert_eq!(
        run.conversation.messages()[2].content[..2],
        [
            result("1", "unknown tool \"fly\"", true),
            result("2", "invalid arguments: not valid JSON", true),
        ]
    );
}

#[tokio::test]
async fn a_response_that_was_cut_continues() {
    let model = Script::new(vec![
        cut(vec![text("The answer is")]),
        cut(vec![call(
            "1",
            "write",
            json!({"path": "a.txt", "content": "half"}),
        )]),
        ended(vec![text("Done.")]),
    ]);

    let mut run = run_of(model, "go");

    run.agent_loop
        .run(&mut run.conversation, &CancellationToken::new())
        .await
        .unwrap();

    let messages = run.conversation.messages();

    let Block::Text { text: told, .. } = &messages[2].content[0] else {
        panic!("the model was not told its answer was cut");
    };

    assert!(told.contains("cut off"));

    // A call in an answer that was cut may be incomplete, so it is not run.
    let Block::ToolResult(unrun) = &messages[4].content[0] else {
        panic!("the call of the answer that was cut has no result");
    };

    assert!(unrun.is_error && unrun.text.starts_with("not executed"));
    assert!(!run.agent_loop.dir.join("a.txt").exists());
    assert!(!run.seen.lines().contains(&"started: write".to_string()));
}

#[tokio::test]
async fn a_response_cut_again_and_again_ends_the_run() {
    let model = Script::new((0..4).map(|_| cut(vec![text("and")])).collect());
    let mut run = run_of(model, "go");

    let error = run
        .agent_loop
        .run(&mut run.conversation, &CancellationToken::new())
        .await
        .unwrap_err();

    assert!(matches!(error, RunError::CutShort(4)));
}

#[tokio::test]
async fn a_refusal_ends_the_run() {
    let model = Script::new(vec![Response {
        content: vec![text("No.")],
        stop: Stop::Refusal,
    }]);

    let mut run = run_of(model, "go");

    let error = run
        .agent_loop
        .run(&mut run.conversation, &CancellationToken::new())
        .await
        .unwrap_err();

    assert!(matches!(error, RunError::Refused));
}

#[tokio::test]
async fn a_failure_of_the_model_ends_the_run_with_it() {
    let mut run = run_of(Script::new(Vec::new()), "go");

    let error = run
        .agent_loop
        .run(&mut run.conversation, &CancellationToken::new())
        .await
        .unwrap_err();

    assert!(matches!(error, RunError::Model(_)));
    assert_eq!(error.to_string(), "the script has nothing left to answer");
}

#[tokio::test]
async fn what_the_user_says_reaches_the_next_turn() {
    let model = Script::new(vec![
        ended(vec![call(
            "1",
            "write",
            json!({"path": "a.txt", "content": "a"}),
        )]),
        ended(vec![text("Done.")]),
    ]);

    // The user speaks while the model writes its first answer.
    model.steers.lock().unwrap().push((1, "in Spanish, please"));

    let mut run = run_of(model, "go");

    run.agent_loop
        .run(&mut run.conversation, &CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(
        run.model.requests()[1][2],
        user(vec![
            result("1", "wrote a.txt (1 lines)", false),
            text("in Spanish, please"),
        ])
    );

    assert!(
        run.seen
            .lines()
            .contains(&"steered: in Spanish, please".to_string())
    );
}

#[tokio::test]
async fn what_the_user_says_as_the_model_finishes_keeps_the_run_going() {
    let model = Script::new(vec![
        ended(vec![text("Done.")]),
        ended(vec![text("Done, and that too.")]),
    ]);

    model.steers.lock().unwrap().push((1, "one more thing"));

    let mut run = run_of(model, "go");

    run.agent_loop
        .run(&mut run.conversation, &CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(
        run.conversation.messages()[2..],
        [
            user(vec![text("one more thing")]),
            assistant(vec![text("Done, and that too.")]),
        ]
    );
}

#[tokio::test]
async fn text_is_told_once_whether_or_not_it_is_told_as_it_is_written() {
    for streams in [false, true] {
        let mut model = Script::new(vec![ended(vec![text("Hello.")])]);

        model.streams = streams;

        let mut run = run_of(model, "go");

        run.agent_loop
            .run(&mut run.conversation, &CancellationToken::new())
            .await
            .unwrap();

        assert_eq!(run.seen.lines(), ["text: Hello.", "answered: End"]);
    }
}

#[tokio::test]
async fn a_run_stops_at_the_turn_limit() {
    let calls = (0..5)
        .map(|index| ended(vec![call(&index.to_string(), "read", json!({"path": "x"}))]))
        .collect();

    let mut run = run_of(Script::new(calls), "go");

    run.agent_loop.max_turns = Some(2);

    let error = run
        .agent_loop
        .run(&mut run.conversation, &CancellationToken::new())
        .await
        .unwrap_err();

    assert!(matches!(error, RunError::TurnLimit(2)));
    assert_eq!(run.model.requests().len(), 2);
}

#[tokio::test]
async fn a_conversation_with_nothing_to_answer_is_not_sent() {
    let mut run = run_of(Script::new(vec![ended(vec![text("Hello.")])]), "go");
    let mut empty = Conversation::new();

    let error = run
        .agent_loop
        .run(&mut empty, &CancellationToken::new())
        .await
        .unwrap_err();

    assert!(matches!(error, RunError::NothingToAnswer));

    // Nor is one the model answered already.
    run.agent_loop
        .run(&mut run.conversation, &CancellationToken::new())
        .await
        .unwrap();

    let error = run
        .agent_loop
        .run(&mut run.conversation, &CancellationToken::new())
        .await
        .unwrap_err();

    assert!(matches!(error, RunError::NothingToAnswer));
    assert_eq!(run.model.requests().len(), 1);
}

/// A model that never answers.
struct Silent;

#[async_trait]
impl Model for Silent {
    async fn respond(
        &self,
        _request: Request<'_>,
        _on_text: &mut OnText<'_>,
    ) -> Result<Response, ModelError> {
        std::future::pending().await
    }
}

/// Cancels after a moment, as a person would while the run works.
fn cancelled_soon() -> CancellationToken {
    let cancel = CancellationToken::new();
    let later = cancel.clone();

    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        later.cancel();
    });

    cancel
}

#[tokio::test]
async fn a_cancel_stops_a_request() {
    let mut run = run_of(Script::default(), "go");

    run.agent_loop.model = Arc::new(Silent);

    let error = run
        .agent_loop
        .run(&mut run.conversation, &cancelled_soon())
        .await
        .unwrap_err();

    assert!(matches!(error, RunError::Cancelled));
    assert_eq!(run.conversation.messages(), [user(vec![text("go")])]);
}

#[tokio::test]
async fn a_cancel_stops_the_calls_and_the_next_run_closes_those_left_open() {
    let model = Script::new(vec![
        ended(vec![
            call("1", "wait", json!({})),
            call("2", "write", json!({"path": "a.txt", "content": "a"})),
        ]),
        ended(vec![text("Stopped.")]),
    ]);

    let mut run = run_of(model, "go");

    let error = run
        .agent_loop
        .run(&mut run.conversation, &cancelled_soon())
        .await
        .unwrap_err();

    assert!(matches!(error, RunError::Cancelled));
    assert!(!run.agent_loop.dir.join("a.txt").exists());

    // The call that was running says how it ended, and the one that never
    // ran is closed when the conversation goes on.
    run.agent_loop
        .run(&mut run.conversation, &CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(
        run.model.requests()[1][2],
        user(vec![
            result("1", "cancelled", true),
            result("2", INTERRUPTED, true),
        ])
    );
}
