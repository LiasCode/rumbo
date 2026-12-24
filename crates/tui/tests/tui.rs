//! The terminal front end, as its host and the person at the terminal see
//! it. What it writes is read by a terminal, so a test sees what a person
//! does.

use std::io::{self, Write};
use std::num::NonZero;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use rumbo_tui::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use rumbo_tui::{Error, Sessions, Stored, Terminal, To, run};
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf,
};
use tokio::sync::mpsc;

const COLUMNS: NonZero<u16> = NonZero::new(50).unwrap();
const WIDER: NonZero<u16> = NonZero::new(60).unwrap();
const ROWS: NonZero<u16> = NonZero::new(24).unwrap();

/// A host by hand, at the other end of the front end's connection.
struct Host {
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    writer: WriteHalf<DuplexStream>,
}

impl Host {
    async fn send(&mut self, mut message: Value) {
        message["jsonrpc"] = json!("2.0");

        self.writer
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
    }

    /// The next message of the front end, or nothing once it is gone.
    async fn next(&mut self) -> Option<Value> {
        let line = soon(self.lines.next_line()).await.unwrap()?;

        Some(serde_json::from_str(&line).unwrap())
    }

    /// Waits for a request, and returns its id and its params.
    async fn asked(&mut self, method: &str) -> (i64, Value) {
        let request = self.next().await.expect("the front end is gone");

        assert_eq!(request["method"], method, "{request}");

        (
            request["id"].as_i64().unwrap_or_default(),
            request["params"].clone(),
        )
    }

    async fn answer(&mut self, id: i64, result: Value) {
        self.send(json!({"id": id, "result": result})).await;
    }

    async fn refuse(&mut self, id: i64, why: &str) {
        self.send(json!({"id": id, "error": {"code": -32603, "message": why}}))
            .await;
    }

    /// Says what the front end is attached to, and answers that nothing was
    /// asked before.
    async fn hello(&mut self, attached: Value) {
        let mut params = json!({
            "protocol": 3,
            "dir": "/work",
            "provider": "canned",
            "model": "small",
            "functions": [
                {"name": "status", "description": "Show the session"},
                {"name": "things", "lists": true},
                {"name": "levels", "lists": true, "params": [{"name": "thing"}]},
                {"name": "use", "description": "Choose one", "params": [
                    {"name": "thing", "values": "things"},
                    {"name": "level", "values": "levels", "description": "how much"},
                ]},
                {"name": "remove", "confirm": "It cannot be undone."},
                {"name": "quit"},
            ],
        });

        params
            .as_object_mut()
            .unwrap()
            .extend(attached.as_object().unwrap().clone());

        self.send(json!({"id": 1, "method": "initialize", "params": params}))
            .await;

        let hello = self.next().await.unwrap();

        assert_eq!(hello["result"], json!({"protocol": 3, "name": "tui"}));

        let (recall, _) = self.asked("recall").await;

        self.answer(recall, json!({"asked": ["before\nthat", "long before"]}))
            .await;
    }

    /// Closes the connection, and waits for the front end to end with the
    /// person still at the terminal.
    async fn leaves(self, person: Person) {
        drop(self);
        soon(person.events.closed()).await;
    }

    async fn described(&mut self, described: Value) {
        let (id, _) = self.asked("describe").await;

        self.answer(id, described).await;
    }

    async fn event(&mut self, run: i64, mut event: Value) {
        event["run"] = json!(run);
        event["session"] = json!("ab12cd34");

        self.send(json!({"method": "event", "params": event})).await;
    }

    async fn ended(&mut self, run: i64, status: &str) {
        self.answer(run, json!({"status": status, "session": "ab12cd34"}))
            .await;
    }
}

/// Waits for what the test expects to happen, and fails when it does not.
async fn soon<T>(expected: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), expected)
        .await
        .expect("it did not happen")
}

/// The terminal what the front end writes goes to.
#[derive(Clone)]
struct Shown(Arc<Mutex<vt100::Parser>>);

impl Write for Shown {
    fn write(&mut self, written: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().process(written);

        Ok(written.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Shown {
    /// What is on the screen, without the blanks at its end.
    fn now(&self) -> String {
        self.0.lock().unwrap().screen().contents()
    }

    /// The text before the cursor in its row.
    fn before_cursor(&self) -> String {
        let terminal = self.0.lock().unwrap();
        let (row, column) = terminal.screen().cursor_position();

        terminal
            .screen()
            .contents_between(row, 0, row, column)
            .trim_end_matches('\n')
            .to_string()
    }
}

/// A person at the terminal.
struct Person {
    events: mpsc::Sender<Event>,
    shown: Shown,
}

impl Person {
    async fn press(&self, code: KeyCode) {
        self.press_with(KeyModifiers::NONE, code).await;
    }

    async fn press_with(&self, modifiers: KeyModifiers, code: KeyCode) {
        let key = KeyEvent::new(code, modifiers);

        self.events.send(Event::Key(key)).await.unwrap();
    }

    async fn types(&self, text: &str) {
        for each in text.chars() {
            self.press(KeyCode::Char(each)).await;
        }
    }

    /// Turns the mouse's wheel once.
    async fn turns(&self, kind: MouseEventKind) {
        let turned = MouseEvent {
            kind,
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };

        self.events.send(Event::Mouse(turned)).await.unwrap();
    }

    /// Writes a line and sends it.
    async fn says(&self, text: &str) {
        self.types(text).await;
        self.press(KeyCode::Enter).await;
    }

    /// Waits until the screen has `expected`.
    async fn sees(&self, expected: &str) {
        self.waits(expected, |now| now.contains(expected)).await;
    }

    async fn waits(&self, expected: &str, until: impl Fn(&str) -> bool) {
        for _ in 0..500 {
            if until(&self.shown.now()) {
                return;
            }

            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        panic!("{expected:?} is not what is shown:\n{}", self.shown.now());
    }
}

/// A host, and the front end's end of its connection.
fn connected() -> (Host, ReadHalf<DuplexStream>, WriteHalf<DuplexStream>) {
    let (front_end, hosts) = tokio::io::duplex(1 << 16);
    let (reader, writer) = tokio::io::split(front_end);
    let (host_reader, host_writer) = tokio::io::split(hosts);

    let host = Host {
        lines: BufReader::new(host_reader).lines(),
        writer: host_writer,
    };

    (host, reader, writer)
}

/// The other sessions there are. The one called `taken` does not open, and
/// what opens has a host by hand.
struct Others {
    stored: Vec<Stored>,
    opened: mpsc::UnboundedSender<(To, Host)>,
}

impl Sessions for Others {
    type Reader = ReadHalf<DuplexStream>;
    type Writer = WriteHalf<DuplexStream>;

    fn list(&self, dir: Option<&str>) -> Result<Vec<Stored>, String> {
        let listed = self.stored.iter();

        Ok(listed
            .filter(|stored| dir.is_none_or(|dir| stored.dir == dir))
            .cloned()
            .collect())
    }

    async fn open(&mut self, to: &To) -> Result<(Self::Reader, Self::Writer), String> {
        if *to == To::Stored("taken".to_string()) {
            return Err("it is in use".to_string());
        }

        let (host, reader, writer) = connected();

        self.opened.send((to.clone(), host)).unwrap();

        Ok((reader, writer))
    }
}

/// Runs the front end with a person at its terminal and `host` at the other
/// end of its connection, and returns how it ended, and what it left.
async fn stage<F>(story: impl FnOnce(Host, Person) -> F) -> (Result<i32, Error>, String)
where
    F: Future<Output = ()>,
{
    stage_among(Vec::new(), |host, person, _| story(host, person)).await
}

/// As `stage`, with other sessions the person can go to, whose hosts are
/// told as they open.
async fn stage_among<F>(
    stored: Vec<Stored>,
    story: impl FnOnce(Host, Person, mpsc::UnboundedReceiver<(To, Host)>) -> F,
) -> (Result<i32, Error>, String)
where
    F: Future<Output = ()>,
{
    let (host, reader, writer) = connected();
    let (opened, opening) = mpsc::unbounded_channel();
    let mut others = Others { stored, opened };
    let (events, pressed) = mpsc::channel(16);

    let shown = Shown(Arc::new(Mutex::new(vt100::Parser::new(ROWS, COLUMNS, 0))));

    shown.0.lock().unwrap().process(b"$ rumbo\r\n");

    let terminal = Terminal {
        out: shown.clone(),
        size: (COLUMNS.get(), ROWS.get()),
        events: pressed,
    };

    let told = story(
        host,
        Person {
            events,
            shown: shown.clone(),
        },
        opening,
    );

    let (ended, ()) = tokio::join!(run(reader, writer, terminal, &mut others), told);

    // However it ended, the terminal is what it was.
    {
        let terminal = shown.0.lock().unwrap();
        let screen = terminal.screen();

        assert!(!screen.alternate_screen());
        assert!(!screen.hide_cursor());
        assert!(!screen.bracketed_paste());
        assert_eq!(screen.mouse_protocol_mode(), vt100::MouseProtocolMode::None);
    }

    (ended, shown.now())
}

const CONTROL: KeyModifiers = KeyModifiers::CONTROL;
const RULE: &str = "─────────────────────────────────────────────────";

#[tokio::test]
async fn a_run_is_shown_as_it_happens_over_the_composer() {
    let (ended, left) = stage(async |mut host: Host, person: Person| {
        host.hello(json!({"objective": "fix the test"})).await;

        let (run, asked) = host.asked("run").await;

        assert_eq!(asked, json!({"objective": "fix the test"}));

        host.described(json!({})).await;

        host.event(run, json!({"type": "text", "text": "Let me **lo"}))
            .await;
        person.sees("● Let me **lo\n").await;
        person.sees("responding 0s · esc to stop").await;

        host.event(run, json!({"type": "text", "text": "ok** at what the test says of it first.\n\n- one\n"}))
            .await;
        host.event(run, json!({"type": "tool_started", "name": "bash", "args": {"command": "cargo test\necho"}}))
            .await;
        host.event(run, json!({"type": "tool_progress", "name": "bash", "text": "compiling\nlinking"}))
            .await;
        person.sees("◌ bash cargo test\n  ⎿  linking\n").await;

        host.event(run, json!({"type": "tool_finished", "name": "bash", "result": "\u{1b}[31m1\u{1b}[0m\n2\n3\n4\n5\n6\n", "failed": true}))
            .await;
        host.event(run, json!({"type": "turn", "usage": {"input": 5}, "context": 50_000, "window": 200_000}))
            .await;
        host.event(run, json!({"type": "something new", "text": "not shown"})).await;
        host.event(run, json!({"type": "text", "text": "Done."})).await;
        host.ended(run, "done").await;

        person.sees("context 25% of 200k").await;

        assert_eq!(
            person.shown.now(),
            format!(
                "  rumbo in /work\n\
                 \n\
                 ▌ fix the test\n\
                 \n\
                 ● Let me look at what the test says of it first.\n\
                 \n\
                 \x20 • one\n\
                 \n\
                 ✗ bash cargo test\n\
                 \x20 ⎿  1\n\
                 \x20    2\n\
                 \x20    3\n\
                 \x20    4\n\
                 \x20    5\n\
                 \x20    6\n\
                 \n\
                 ● Done.\n\
                 \n\n\n\
                 {RULE}\n\
                 > ask for something, or / for the commands\n\
                 {RULE}\n\
                 \x20 canned/small · context 25% of 200k"
            )
        );

        // The same key leaves, once the person was told so.
        person.press_with(CONTROL, KeyCode::Char('c')).await;
        person.sees("ctrl+c again to leave").await;
        person.press_with(CONTROL, KeyCode::Char('c')).await;

        assert_eq!(host.next().await, None);
    })
    .await;

    assert_eq!(ended.unwrap(), 0);

    assert_eq!(left, "$ rumbo\ngo on with: rumbo -s ab12cd34");
}

#[tokio::test]
async fn what_the_model_thinks_is_shown_apart_from_what_it_answers() {
    let (ended, _) = stage(async |mut host: Host, person: Person| {
        host.hello(json!({"objective": "fix it"})).await;
        let (run, _) = host.asked("run").await;
        host.described(json!({})).await;

        host.event(run, json!({"type": "thought", "text": "**The te"}))
            .await;
        person.sees("○ **The te\n").await;
        person.sees("thinking 0s · esc to stop").await;

        host.event(
            run,
            json!({"type": "thought", "text": "st fails**\nweb search: why\n"}),
        )
        .await;
        host.event(run, json!({"type": "text", "text": "Fixed"}))
            .await;
        person
            .sees("○ The test fails\n  web search: why\n\n● Fixed")
            .await;
        person.sees("responding 0s · esc to stop").await;

        host.ended(run, "done").await;
        host.leaves(person).await;
    })
    .await;

    assert!(matches!(ended, Err(Error::Closed)));
}

#[tokio::test]
async fn tool_views_change_without_sending_the_draft_or_repeating_a_call() {
    let (ended, _) = stage(async |mut host: Host, person: Person| {
        host.hello(json!({"objective": "inspect"})).await;
        let (run, _) = host.asked("run").await;
        host.described(json!({})).await;

        for (path, result) in [("a.rs", "first\n2\n3\n4\nlast"), ("b.rs", "second")] {
            host.event(
                run,
                json!({"type": "tool_started", "name": "read", "args": {"path": path}}),
            )
            .await;
            person.sees("running read").await;
            host.event(
                run,
                json!({"type": "tool_finished", "name": "read", "result": result}),
            )
            .await;
            person.sees(&format!("✓ read {path}")).await;
        }

        person.types("draft").await;
        person.sees("… 1 more line · ctrl+o").await;
        person.press_with(CONTROL, KeyCode::Char('o')).await;
        person.sees("last\n✓ read b.rs").await;
        person.press_with(CONTROL, KeyCode::Char('o')).await;
        person.sees("✓ 2 reads").await;
        assert!(!person.shown.now().contains("first"));

        person.press_with(CONTROL, KeyCode::Char('o')).await;
        person.sees("… 1 more line · ctrl+o").await;
        let row = person
            .shown
            .now()
            .lines()
            .position(|line| line == "✓ read a.rs")
            .unwrap();
        let click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 0,
            row: row as u16,
            modifiers: KeyModifiers::NONE,
        };

        person.events.send(Event::Mouse(click)).await.unwrap();
        person.sees("last\n✓ read b.rs").await;
        person.events.send(Event::Mouse(click)).await.unwrap();
        person.sees("✓ read a.rs\n✓ read b.rs\n  ⎿  second").await;
        assert_eq!(person.shown.before_cursor(), "> draft");

        host.leaves(person).await;
    })
    .await;

    assert!(matches!(ended, Err(Error::Closed)));
}

#[tokio::test]
async fn markdown_keeps_its_columns_while_streaming_and_after_a_resize() {
    let (ended, _) = stage(async |mut host: Host, person: Person| {
        host.hello(json!({"objective": "plan"})).await;
        let (run, _) = host.asked("run").await;
        host.described(json!({})).await;

        let text = "# Plan\n> **Note**\n```rust\nlet x = 1;\n```\n- [x] Run `cargo` tests";
        host.event(run, json!({"type": "text", "text": text})).await;
        person
            .sees("● Plan\n  ▎ Note\n  │ let x = 1;\n  ✓ Run cargo tests")
            .await;

        host.ended(run, "done").await;
        person
            .events
            .send(Event::Resize(17, ROWS.get()))
            .await
            .unwrap();
        person.sees("  ✓ Run cargo\n    tests").await;
        person
            .events
            .send(Event::Resize(COLUMNS.get(), ROWS.get()))
            .await
            .unwrap();
        person.sees("  ✓ Run cargo tests").await;

        host.leaves(person).await;
    })
    .await;

    assert!(matches!(ended, Err(Error::Closed)));
}

#[tokio::test]
async fn a_streamed_table_is_folded_again_with_the_transcript() {
    let (ended, _) = stage(async |mut host: Host, person: Person| {
        host.hello(json!({"objective": "results"})).await;
        let (run, _) = host.asked("run").await;
        host.described(json!({})).await;

        host.event(run, json!({"type": "text", "text": "Name | Count\n"}))
            .await;
        person.sees("● Name | Count").await;
        let text = ":--- | ---:\n**unit** tests | `42`";
        host.event(run, json!({"type": "text", "text": text})).await;
        let wide = "● Name       │ Count\n  ───────────┼──────\n  unit tests │    42";
        person.sees(wide).await;

        host.ended(run, "done").await;
        person
            .events
            .send(Event::Resize(16, ROWS.get()))
            .await
            .unwrap();
        person
            .sees("● Name  │ Count\n  ──────┼──────\n  unit  │    42\n  tests │")
            .await;
        person
            .events
            .send(Event::Resize(COLUMNS.get(), ROWS.get()))
            .await
            .unwrap();
        person.sees(wide).await;

        host.leaves(person).await;
    })
    .await;

    assert!(matches!(ended, Err(Error::Closed)));
}

#[tokio::test]
async fn the_conversation_is_gone_through_while_it_goes_on() {
    let (ended, _) = stage(async |mut host: Host, person: Person| {
        host.hello(json!({"objective": "count"})).await;

        let (run, _) = host.asked("run").await;

        host.described(json!({})).await;

        let counted = |from: i64, to: i64| {
            let text: String = (from..=to).map(|each| format!("- n{each}\n")).collect();

            json!({"type": "text", "text": text})
        };

        // The last of it is in view as it comes.
        host.event(run, counted(1, 50)).await;
        person.sees("• n50\n\n").await;
        assert!(!person.shown.now().contains("n20\n"));

        person.turns(MouseEventKind::ScrollUp).await;
        person.sees("• n47\n  ↓ 3 more").await;
        person.press(KeyCode::PageUp).await;
        person.sees("• n31\n  ↓ 19 more").await;

        // What comes meanwhile does not move what the person reads.
        host.event(run, counted(51, 60)).await;
        person.sees("• n31\n  ↓ 29 more").await;

        person.press_with(CONTROL, KeyCode::Home).await;
        person
            .waits("the start", |now| now.starts_with("  rumbo in /work\n"))
            .await;
        person.press(KeyCode::PageDown).await;
        person.sees("• n30\n  ↓ 30 more").await;

        // Back at the end, what comes is in view again.
        person.press_with(CONTROL, KeyCode::End).await;
        person.sees("• n60\n\n").await;
        host.event(run, counted(61, 61)).await;
        person.sees("• n61\n\n").await;

        // So it is once the person says something.
        person.turns(MouseEventKind::ScrollUp).await;
        person.turns(MouseEventKind::ScrollDown).await;
        person.sees("• n61\n\n").await;
        person.press(KeyCode::PageUp).await;
        person.sees("more · ctrl+end").await;
        person.says("enough").await;
        host.asked("steer").await;
        person.sees("▌ enough\n\n").await;

        host.leaves(person).await;
    })
    .await;

    assert!(matches!(ended, Err(Error::Closed)));
}

#[tokio::test]
async fn a_run_is_told_something_more_and_stopped() {
    let (ended, _) = stage(async |mut host: Host, person: Person| {
        host.hello(json!({})).await;
        host.described(json!({})).await;

        person.says("go").await;

        let (run, asked) = host.asked("run").await;

        assert_eq!(asked, json!({"objective": "go"}));

        person.says("and quickly").await;

        let (steer, told) = host.asked("steer").await;

        assert_eq!(told, json!({"run": run, "text": "and quickly"}));

        person.sees("Pending (1) · and quickly").await;
        host.answer(steer, json!({})).await;
        person
            .waits("acknowledged message", |screen| {
                !screen.contains("Pending (1)")
            })
            .await;
        person.sees("▌ and quickly\n").await;

        // What could not be told is the person's again.
        person.says("too late").await;

        let (steer, _) = host.asked("steer").await;

        host.refuse(steer, "the run ended first").await;
        person.sees("it was not told: the run ended first").await;
        person.sees(&format!("{RULE}\n> too late\n{RULE}")).await;

        person.press(KeyCode::Esc).await;

        let cancel = host.next().await.unwrap();

        assert_eq!(cancel["method"], "cancel");
        assert_eq!(cancel["params"], json!({"run": run}));

        host.event(run, json!({"type": "tool_started", "name": "wait"}))
            .await;
        host.ended(run, "cancelled").await;
        person
            .sees("– wait\n  ⎿  did not return\n\n  stopped\n")
            .await;

        // A run the host does not take gives back what it was asked.
        person.press(KeyCode::Enter).await;

        let (run, _) = host.asked("run").await;

        host.refuse(run, "no model is chosen").await;
        person.sees("  no model is chosen\n").await;
        person.sees(&format!("{RULE}\n> too late\n{RULE}")).await;

        person.press_with(CONTROL, KeyCode::Char('c')).await;
        person.says("/continue").await;

        let (_, asked) = host.asked("run").await;

        assert_eq!(asked, json!({"resume": true}));

        host.leaves(person).await;
    })
    .await;

    assert!(matches!(ended, Err(Error::Closed)));
}

#[tokio::test]
async fn file_suggestions_insert_a_relative_reference_without_sending_the_file() {
    let (ended, _) = stage(async |mut host: Host, person: Person| {
        host.hello(json!({"dir": env!("CARGO_MANIFEST_DIR")})).await;
        host.described(json!({})).await;
        person.sees("Start a conversation").await;
        person.types("check @cmpsrrs").await;
        let file = std::path::Path::new("src").join("composer.rs");
        person.sees(&format!("› {}", file.display())).await;
        person.press(KeyCode::Tab).await;
        person.sees(&format!("> check @{} ", file.display())).await;
        person.says("now").await;
        let (_, asked) = host.asked("run").await;
        assert_eq!(
            asked,
            json!({"objective": format!("check @{} now", file.display())})
        );
        person.sees("esc to stop").await;
        assert!(!person.shown.now().contains("Start a conversation"));
        host.leaves(person).await;
    })
    .await;

    assert!(matches!(ended, Err(Error::Closed)));
}

#[tokio::test]
async fn successful_replacements_and_reported_usage_are_visible() {
    let (ended, _) = stage(async |mut host: Host, person: Person| {
        host.hello(json!({"objective": "edit"})).await;
        let (run, _) = host.asked("run").await;
        host.described(json!({})).await;
        person.press_with(CONTROL, KeyCode::Char('t')).await;
        person.sees("Token usage not reported yet").await;
        host.event(run, json!({"type":"turn", "usage": {"input": 7, "cache_write": 2, "cache_read": 5, "output": 1}})).await;
        host.event(run, json!({"type":"turn", "usage": {"input": 3, "output": 4}})).await;
        person.sees("12 in, 5 cached, 5 out").await;
        host.event(run, json!({"type":"tool_started", "name":"edit", "args": {"path":"a.rs", "old":"same\nold\ntail", "new":"same\nnew\ntail"}})).await;
        host.event(run, json!({"type":"tool_finished", "name":"edit", "result":"edited a.rs"})).await;
        person.sees("✓ edit a.rs\n  ⎿  - old\n     + new\n     edited a.rs").await;
        host.event(run, json!({"type":"tool_started", "name":"edit", "args": {"path":"b.rs", "old":"before", "new":"rejected"}})).await;
        host.event(run, json!({"type":"tool_finished", "name":"edit", "result":"not found", "failed":true})).await;
        person.sees("✗ edit b.rs\n  ⎿  not found").await;
        assert!(!person.shown.now().contains("rejected"));
        host.leaves(person).await;
    }).await;

    assert!(matches!(ended, Err(Error::Closed)));
}

#[tokio::test]
async fn a_command_is_completed_with_what_there_is_and_done() {
    let (ended, _) = stage(async |mut host: Host, person: Person| {
        host.hello(json!({})).await;

        host.described(json!({
            "offers": {"functions": [{"name": "login"}, {"name": "status"}]},
            "extensions": [{"name": "notes", "functions": [{"name": "forget"}]}],
        }))
        .await;

        // Those that only list are no commands.
        person.types("/").await;
        person.sees("  1 of 11").await;
        person.press(KeyCode::Up).await;
        person
            .sees("  provider-status\n› notes-forget\n  11 of 11")
            .await;
        assert!(!person.shown.now().contains("things"));

        person.types("us").await;
        person.sees("› use              Choose one").await;
        person.press(KeyCode::Enter).await;

        let (id, asked) = host.asked("invoke").await;

        assert_eq!(
            asked,
            json!({"target": "host", "name": "things", "params": {}})
        );

        host.answer(
            id,
            json!({"values": [
                {"value": "alpha", "label": "The first"},
                {"value": "beta"},
            ]}),
        )
        .await;

        // Nothing is chosen until the person does, or writes part of it.
        person.sees("  alpha  The first\n  beta").await;
        person.types("be").await;
        person.sees("› beta").await;
        person.press(KeyCode::Tab).await;

        // What the next one takes depends on it.
        let (id, asked) = host.asked("invoke").await;

        assert_eq!(asked["name"], "levels");
        assert_eq!(asked["params"], json!({"thing": "beta"}));

        host.answer(id, json!({"values": [{"value": "low"}, {"value": "high"}]}))
            .await;
        person.sees("  low\n  high").await;
        assert_eq!(person.shown.before_cursor(), "> /use beta ");

        person.press(KeyCode::Down).await;
        person.press(KeyCode::Down).await;
        person.sees("› high").await;
        person.press(KeyCode::Enter).await;

        let (id, asked) = host.asked("invoke").await;

        assert_eq!(
            asked,
            json!({"target": "host", "name": "use", "params": {"thing": "beta", "level": "high"}})
        );

        // The provider changed, so what it offers is asked again.
        host.answer(
            id,
            json!({
                "text": "using beta",
                "state": {"dir": "/work", "provider": "other", "model": "big"},
            }),
        )
        .await;
        host.described(json!({})).await;
        person.sees("▌ /use beta high\n\n  using beta\n").await;
        person.sees("  other/big").await;

        // What is wrong is said, and stays to be put right.
        person.says("/nothing").await;
        person.sees("there is no command /nothing").await;
        person.sees(&format!("{RULE}\n> /nothing\n{RULE}")).await;
        person.press_with(CONTROL, KeyCode::Char('u')).await;

        // A path is no command.
        person.says("/etc/hosts is wrong").await;

        let (_, asked) = host.asked("run").await;

        assert_eq!(asked, json!({"objective": "/etc/hosts is wrong"}));

        host.leaves(person).await;
    })
    .await;

    assert!(matches!(ended, Err(Error::Closed)));
}

#[tokio::test]
async fn a_person_is_asked_and_answers_or_does_not() {
    let (ended, _) = stage(async |mut host: Host, person: Person| {
        host.hello(json!({})).await;
        host.described(json!({"offers": {"functions": [{"name": "login"}]}}))
            .await;

        person.sees("canned/small").await;
        person.says("/login").await;

        let (login, asked) = host.asked("invoke").await;

        assert_eq!(
            asked,
            json!({"target": "provider", "name": "login", "params": {}})
        );

        let ask = |id: i64, secret: bool| {
            json!({"id": id, "method": "ask", "params": {
                "invoke": login, "text": "The code?", "secret": secret,
            }})
        };

        host.send(json!({"method": "event", "params": {
            "type": "text", "invoke": login, "text": "Open the page",
        }}))
        .await;
        host.send(ask(70, true)).await;
        person.sees("  Open the page\n\n").await;
        person.sees("The code?\n> \n").await;

        // A secret is not shown, now or later.
        person.types("4711").await;
        person.sees("> ••••\n").await;
        person.press(KeyCode::Enter).await;

        let reply = host.next().await.unwrap();

        assert_eq!(
            (&reply["id"], &reply["result"]),
            (&json!(70), &json!({"text": "4711"}))
        );
        person.sees("The code? (not shown)").await;
        assert!(!person.shown.now().contains("4711"));

        host.send(ask(71, false)).await;
        person.sees("The code?\n> \n").await;
        person.press(KeyCode::Esc).await;

        let reply = host.next().await.unwrap();

        assert_eq!(reply["id"], 71);
        assert!(reply["error"].is_object());

        // A question of what nobody follows is not shown.
        host.send(json!({"id": 72, "method": "ask", "params": {"run": 99, "text": "Sure?"}}))
            .await;
        assert!(host.next().await.unwrap()["error"].is_object());

        // One whose function ended is gone with it.
        host.send(ask(73, false)).await;
        person.sees("The code?\n> \n").await;
        host.answer(login, json!({})).await;
        person.sees("  done\n").await;
        person.sees("> ask for something").await;

        // What cannot be undone is done once the person agrees.
        person.says("/remove").await;
        person.sees("It cannot be undone.\n").await;
        person.press(KeyCode::Char('n')).await;
        person.sees("nothing was done").await;
        person.says("/remove").await;
        person.sees("It cannot be undone.\n").await;
        person.press(KeyCode::Char('y')).await;

        let (_, asked) = host.asked("invoke").await;

        assert_eq!(asked["name"], "remove");

        host.leaves(person).await;
    })
    .await;

    // The host went away, which the person did not ask for.
    assert!(matches!(ended, Err(Error::Closed)));
}

#[tokio::test]
async fn reviewing_a_snapshot_keeps_the_draft_and_finds_hidden_output() {
    let (ended, _) = stage(async |mut host: Host, person: Person| {
        host.hello(json!({"objective": "inspect"})).await;
        let (run, _) = host.asked("run").await;
        host.described(json!({})).await;
        host.event(run, json!({"type": "tool_started", "name": "read", "args": {"path": "a.rs"}})).await;
        host.event(run, json!({"type": "tool_finished", "name": "read", "result": "first match\n2\n3\n4\nlast match"})).await;
        person.sees("1 more line").await;
        person.types("draft").await;
        person.press_with(CONTROL, KeyCode::Char('f')).await;
        person.types("MATCH").await;
        person.sees("2/2 · ↑↓ matches").await;
        person.sees("last match").await;
        person.press(KeyCode::Up).await;
        person.sees("1/2 · ↑↓ matches").await;
        host.event(run, json!({"type":"text", "text":"another match"})).await;
        person.press(KeyCode::Down).await;
        person.sees("2/2 · ↑↓ matches").await;
        person.press(KeyCode::Enter).await;
        person.sees("Review ").await;
        person.press(KeyCode::Enter).await;
        person.sees("another match").await;
        person.sees("last match").await;
        assert_eq!(person.shown.before_cursor(), "> draft");

        person.press_with(CONTROL, KeyCode::Char('n')).await;
        person.sees("Review ").await;
        person.press(KeyCode::Char('u')).await;
        person.sees("Review 3/").await;
        person.press(KeyCode::Char('e')).await;
        person.sees("No errors").await;
        person.press(KeyCode::Esc).await;
        person.sees("> draft").await;
        host.leaves(person).await;
    }).await;

    assert!(matches!(ended, Err(Error::Closed)));
}

#[tokio::test]
async fn searching_recalls_a_message_for_editing_without_sending_it() {
    let (ended, _) = stage(async |mut host: Host, person: Person| {
        host.hello(json!({})).await;
        host.described(json!({})).await;
        person.types("draft").await;
        person.press_with(CONTROL, KeyCode::Char('r')).await;
        person.types("absent").await;
        person.sees("No matching messages").await;
        person.press(KeyCode::Esc).await;
        person.sees("> draft").await;

        person.press_with(CONTROL, KeyCode::Char('r')).await;
        person.types("BEFORE").await;
        person.sees("› before ↵ that").await;
        person.press(KeyCode::Down).await;
        person.sees("› long before").await;
        person.press(KeyCode::Enter).await;
        person.sees("> long before").await;
        person.press_with(CONTROL, KeyCode::Char('z')).await;
        person.sees("> draft").await;
        person.press_with(CONTROL, KeyCode::Char('y')).await;
        person.sees("> long before").await;
        person.says("!").await;
        let (_, asked) = host.asked("run").await;
        assert_eq!(asked, json!({"objective": "long before!"}));
        host.leaves(person).await;
    })
    .await;

    assert!(matches!(ended, Err(Error::Closed)));
}

#[tokio::test]
async fn fuzzy_commands_complete_before_running_and_help_is_temporary() {
    let (ended, _) = stage(async |mut host: Host, person: Person| {
        host.hello(json!({})).await;
        host.described(json!({})).await;
        person.types("/hlp").await;
        person.sees("tui · /help").await;
        person.press(KeyCode::Enter).await;
        person.sees("> /help").await;
        person.press(KeyCode::Enter).await;
        person.sees("Help · ↑↓ scroll · esc close").await;
        person.sees("ctrl+r").await;
        person.press(KeyCode::End).await;
        person.sees("/quit").await;
        person.press(KeyCode::Esc).await;
        person.sees("> ask for something").await;
        assert!(!person.shown.now().contains("▌ /help"));
        person.sees("Start a conversation").await;
        host.leaves(person).await;
    })
    .await;

    assert!(matches!(ended, Err(Error::Closed)));
}

#[tokio::test]
async fn folded_pastes_are_sent_as_text_and_removed_as_a_unit() {
    let (ended, _) = stage(async |mut host: Host, person: Person| {
        host.hello(json!({})).await;
        host.described(json!({})).await;
        person.types("check: ").await;
        let text = "ü\n".repeat(10) + "end";
        person
            .events
            .send(Event::Paste(text.clone()))
            .await
            .unwrap();
        person.sees("[Pasted · 11 lines · ctrl+p]").await;
        person.press(KeyCode::Backspace).await;
        person.sees(&format!("> check: \n{RULE}")).await;
        person.press_with(CONTROL, KeyCode::Char('z')).await;
        person.sees("[Pasted · 11 lines · ctrl+p]").await;
        person.says("!").await;
        let (_, asked) = host.asked("run").await;
        assert_eq!(asked, json!({"objective": format!("check: {text}!")}));
        host.leaves(person).await;
    })
    .await;

    assert!(matches!(ended, Err(Error::Closed)));
}

#[tokio::test]
async fn what_is_written_is_changed_and_brought_back() {
    let (ended, _) = stage(async |mut host: Host, person: Person| {
        host.hello(json!({})).await;
        host.described(json!({})).await;

        person.types("now\\").await;
        person.press(KeyCode::Enter).await;
        person.types("ten").await;
        person.press_with(KeyModifiers::ALT, KeyCode::Enter).await;
        person
            .events
            .send(Event::Paste("a\r\n\tb\u{1b}[2J".to_string()))
            .await
            .unwrap();
        person
            .sees(&format!("{RULE}\n> now\n  ten\n  a\n      b\n{RULE}"))
            .await;

        // Above the first line is what was asked before, and under the last
        // of that, what was being written.
        for _ in 0..4 {
            person.press(KeyCode::Up).await;
        }

        person
            .sees(&format!("{RULE}\n> before\n  that\n{RULE}"))
            .await;
        person.press(KeyCode::Down).await;
        person.sees(&format!("{RULE}\n> now\n  ten\n")).await;

        // It is never taller than its share of the terminal.
        person
            .events
            .send(Event::Paste("\n".repeat(40) + "end"))
            .await
            .unwrap();
        person.sees("[Pasted · 41 lines · ctrl+p]").await;
        person.press_with(CONTROL, KeyCode::Char('p')).await;
        person.sees(&format!("  end\n{RULE}\n  canned/small")).await;
        person.press_with(CONTROL, KeyCode::Char('c')).await;

        let words = "one two three four five six seven eight nine";

        // In a terminal of another size it is all drawn again in its place.
        person.types(words).await;
        person.sees(words).await;
        person
            .shown
            .0
            .lock()
            .unwrap()
            .screen_mut()
            .set_size(ROWS, WIDER);
        person
            .events
            .send(Event::Resize(WIDER.get(), ROWS.get()))
            .await
            .unwrap();

        let rule = "─".repeat(59);

        person
            .sees(&format!("\n{rule}\n> {}\n{rule}\n", words))
            .await;

        let now = person.shown.now();

        assert_eq!(now.matches(words).count(), 1, "{now}");
        assert_eq!(now.matches("canned/small").count(), 1, "{now}");

        person.press_with(CONTROL, KeyCode::Char('u')).await;
        person.press_with(CONTROL, KeyCode::Char('d')).await;

        assert_eq!(host.next().await, None);
    })
    .await;

    assert_eq!(ended.unwrap(), 0);
}

#[tokio::test]
async fn a_session_that_is_continued_is_shown_as_it_was() {
    let (ended, _) = stage(async |mut host: Host, person: Person| {
        host.hello(json!({"session": "ab12cd34", "title": "the test", "resume": true}))
            .await;

        let (history, _) = host.asked("history").await;

        host.answer(
            history,
            json!({"events": [
                {"type": "objective", "text": "fix it", "files": ["/a.png"]},
                {"type": "text", "text": "Fixed."},
                {"type": "ended", "status": "done"},
                {"type": "objective", "text": "again"},
                {"type": "tool_started", "name": "read", "args": {"path": "a.rs"}},
                {"type": "ended", "status": "failed", "text": "no answer"},
            ]}),
        )
        .await;

        let (run, asked) = host.asked("run").await;

        assert_eq!(asked, json!({"resume": true}));

        host.described(json!({})).await;
        host.ended(run, "done").await;
        person
            .waits("the run to end", |now| !now.contains("working"))
            .await;

        let now = person.shown.now();

        assert!(
            now.starts_with(
                "  rumbo in /work\n  the test\n\
                 \n▌ fix it\n▌ /a.png\n\
                 \n● Fixed.\n\
                 \n▌ again\n\
                 \n– read a.rs\n  ⎿  did not return\n\
                 \n  no answer\n\n"
            ),
            "{now}"
        );

        person.says("/quit").await;

        let (_, asked) = host.asked("invoke").await;

        assert_eq!(asked["name"], "quit");

        host.leaves(person).await;
    })
    .await;

    // This time the person asked for it.
    assert_eq!(ended.unwrap(), 0);
}

/// A session of the directory `dir`, last used three hours ago.
fn stored(id: &str, title: &str, dir: &str) -> Stored {
    Stored {
        id: id.to_string(),
        title: title.to_string(),
        dir: dir.to_string(),
        used: SystemTime::now() - Duration::from_secs(3 * 60 * 60 + 60),
        in_use: false,
    }
}

#[tokio::test]
async fn a_session_is_found_and_gone_to() {
    let others = vec![
        stored("ab12cd34", "the test", "/work"),
        stored("taken", "a busy one", "/work"),
        stored("ef56", "fix the build", "/home/site"),
        stored("9a9a", "write the guide", "/home/docs"),
    ];

    let (ended, left) = stage_among(
        others,
        async |mut host: Host, person: Person, mut opening| {
            host.hello(json!({"session": "ab12cd34"})).await;
            host.asked("history").await;
            host.described(json!({})).await;
            person.press_with(CONTROL, KeyCode::Char('t')).await;

            // Those of this directory are first, and the one shown is no place
            // to go.
            person.says("/sessions").await;
            person.sees("›   3h  the test  this one\n").await;
            person.sees("    3h  a busy one\n").await;
            assert!(!person.shown.now().contains("fix the build"));
            person.press(KeyCode::Enter).await;
            person.sees("> ask for something").await;

            // One that does not open leaves the person here.
            person.says("/sessions").await;
            person.types("busy").await;
            person.sees("›   3h  a busy one\n").await;
            person.press(KeyCode::Enter).await;
            person.sees("  it is in use\n").await;

            // Words are looked for in the title and the directory.
            person.says("/sessions").await;
            person.press(KeyCode::Tab).await;
            person.sees("    3h  site  fix the build\n").await;
            person.types("site the").await;
            person.sees("›   3h  site  fix the build\n").await;
            assert!(!person.shown.now().contains("write the guide"));
            person.types("x").await;
            person.sees("No matching sessions").await;
            person.press(KeyCode::Backspace).await;
            person.press(KeyCode::Enter).await;

            let (to, mut other) = soon(opening.recv()).await.unwrap();

            assert_eq!(to, To::Stored("ef56".to_string()));

            other
                .hello(json!({"session": "ef56", "title": "fix the build", "dir": "/home/site"}))
                .await;

            // The one left is not kept open.
            assert!(host.next().await.is_none());

            let (history, _) = other.asked("history").await;
            let events = json!([{"type": "objective", "text": "it does not build"}]);

            other.answer(history, json!({"events": events})).await;
            other.described(json!({})).await;
            person
                .sees("  rumbo in /home/site\n  fix the build\n\n▌ it does not build\n")
                .await;

            // What the person sees stays as they had it.
            person.sees("Token usage not reported yet").await;
            assert!(!person.shown.now().contains("it is in use"));

            // What they write goes to the session they are in.
            person.says("/new").await;

            let (to, mut new) = soon(opening.recv()).await.unwrap();

            assert_eq!(
                to,
                To::New {
                    dir: "/home/site".to_string()
                }
            );

            new.hello(json!({"dir": "/home/site"})).await;
            assert!(other.next().await.is_none());
            new.described(json!({})).await;
            person.says("go").await;

            let (run, asked) = new.asked("run").await;

            assert_eq!(asked, json!({"objective": "go"}));
            person.sees("working").await;
            new.answer(run, json!({"status": "done", "session": "77aa"}))
                .await;
            person
                .waits("the run to end", |now| !now.contains("working"))
                .await;

            person.press_with(CONTROL, KeyCode::Char('d')).await;
            assert!(new.next().await.is_none());
        },
    )
    .await;

    assert_eq!(ended.unwrap(), 0);
    assert!(left.contains("go on with: rumbo -s 77aa"), "{left}");
}

#[tokio::test]
async fn a_branch_is_gone_to_and_a_run_is_not_left_by_mistake() {
    let (ended, _) = stage_among(
        Vec::new(),
        async |mut host: Host, person: Person, mut opening| {
            host.hello(json!({"functions": [{"name": "branch"}]})).await;
            host.described(json!({})).await;
            person.says("go").await;

            let (run, _) = host.asked("run").await;

            person.says("/new").await;
            person.sees("Going to another session stops").await;
            person.press(KeyCode::Char('n')).await;
            person.sees("still in this session").await;

            host.ended(run, "done").await;
            person
                .waits("the run to end", |now| !now.contains("working"))
                .await;

            person.says("/branch").await;

            let (branch, _) = host.asked("invoke").await;

            let made = json!({
                "text": "session ef56 is a branch",
                "values": [{"value": "ef56", "label": "Branch go"}],
            });

            host.answer(branch, made).await;

            let (to, mut other) = soon(opening.recv()).await.unwrap();

            assert_eq!(to, To::Stored("ef56".to_string()));
            other
                .hello(json!({"session": "ef56", "title": "Branch go", "resume": true}))
                .await;
            assert!(host.next().await.is_none());
            other.asked("history").await;
            other.asked("run").await;
            other.described(json!({})).await;
            person.sees("  Branch go\n").await;

            person.says("/new").await;
            person.sees("Going to another session stops").await;
            person.press(KeyCode::Char('y')).await;

            let (_, mut new) = soon(opening.recv()).await.unwrap();

            new.hello(json!({})).await;
            assert!(other.next().await.is_none());
            new.leaves(person).await;
        },
    )
    .await;

    // The host of the session shown went away.
    assert!(matches!(ended, Err(Error::Closed)));
}
