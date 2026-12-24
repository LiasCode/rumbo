//! The plain front end, as its host and the person at the terminal see it.

use std::time::Duration;

use rumbo_plain::{Error, Terminal, run};
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf,
};
use tokio::sync::mpsc;

/// A host by hand, at the other end of the front end's connection.
struct Host {
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    writer: WriteHalf<DuplexStream>,
}

impl Host {
    async fn send(&mut self, message: Value) {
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

    /// Says what the front end is attached to, and returns its answer.
    async fn hello(&mut self, attached: Value) -> Value {
        let mut params =
            json!({"protocol": 3, "dir": "/work", "provider": "canned", "model": "small"});

        params
            .as_object_mut()
            .unwrap()
            .extend(attached.as_object().unwrap().clone());

        self.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": params}))
            .await;

        self.next().await.expect("the front end said nothing")
    }

    /// Waits for a run to be asked for, and returns its id and what it
    /// was asked with.
    async fn asked(&mut self) -> (i64, Value) {
        let request = self.next().await.expect("the front end asked for no run");

        assert_eq!(request["method"], "run");

        (request["id"].as_i64().unwrap(), request["params"].clone())
    }

    async fn event(&mut self, run: i64, event: Value) {
        let mut params = json!({"run": run, "session": "ab12cd34"});

        params
            .as_object_mut()
            .unwrap()
            .extend(event.as_object().unwrap().clone());

        self.send(json!({"jsonrpc": "2.0", "method": "event", "params": params}))
            .await;
    }

    async fn ended(&mut self, run: i64, status: &str) {
        self.send(json!({"jsonrpc": "2.0", "id": run, "result": {
            "status": status,
            "session": "ab12cd34",
        }}))
        .await;
    }
}

/// Waits for what the test expects to happen, and fails when it does not.
async fn soon<T>(expected: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), expected)
        .await
        .expect("it did not happen")
}

/// What the person at the terminal read.
#[derive(Debug, Default)]
struct Shown {
    out: String,
    status: String,
}

/// A person at a terminal who can interrupt.
struct Person {
    interrupt: mpsc::Sender<()>,
}

/// Runs the front end with `input` at its terminal, and `host` at the
/// other end of its connection. It returns how the front end ended, and
/// what it showed.
async fn stage<I, F>(
    input: I,
    interactive: bool,
    host: impl FnOnce(Host, Person) -> F,
) -> (Result<i32, Error>, Shown)
where
    I: AsyncRead + Unpin,
    F: Future<Output = ()>,
{
    let (front_end, hosts) = tokio::io::duplex(1 << 16);
    let (reader, writer) = tokio::io::split(front_end);
    let (host_reader, host_writer) = tokio::io::split(hosts);
    let (interrupt, interrupts) = mpsc::channel(1);

    let mut out = Vec::new();
    let mut status = Vec::new();

    let terminal = Terminal {
        input,
        interactive,
        out: &mut out,
        status: &mut status,
        interrupts,
    };

    let scripted = host(
        Host {
            lines: BufReader::new(host_reader).lines(),
            writer: host_writer,
        },
        Person { interrupt },
    );

    let (ended, ()) = soon(async { tokio::join!(run(reader, writer, terminal), scripted) }).await;

    let shown = Shown {
        out: String::from_utf8(out).unwrap(),
        status: String::from_utf8(status).unwrap(),
    };

    (ended, shown)
}

/// A terminal nobody types at.
const SILENT: &[u8] = b"";

#[tokio::test]
async fn what_was_already_asked_is_run_and_shown_as_it_happens() {
    let (ended, shown) = stage(SILENT, true, async |mut host: Host, _person| {
        let hello = host.hello(json!({"objective": "fix the test"})).await;

        assert_eq!(hello["result"], json!({"protocol": 3, "name": "plain"}));

        let (run, asked) = host.asked().await;

        assert_eq!(asked, json!({"objective": "fix the test"}));

        host.event(run, json!({"type": "context", "sections": ["instructions", "skills"]}))
            .await;
        host.event(run, json!({"type": "thought", "text": "The test "})).await;
        host.event(run, json!({"type": "thought", "text": "fails.\n"})).await;
        host.event(run, json!({"type": "text", "text": "Let me "})).await;
        host.event(run, json!({"type": "text", "text": "look"})).await;
        host.event(run, json!({"type": "thought", "text": "web search: err"})).await;
        host.event(run, json!({"type": "turn", "usage": {"input": 10, "output": 4, "cache_write": 90}, "context": 104, "window": 200000}))
            .await;
        host.event(run, json!({"type": "tool_started", "name": "bash", "args": {"command": "cargo test\necho done"}}))
            .await;
        host.event(run, json!({"type": "tool_finished", "name": "bash", "result": "\nerror: it failed\nmore", "failed": true}))
            .await;
        host.event(run, json!({"type": "tool_started", "name": "read", "args": {"path": "src/lib.rs"}}))
            .await;
        host.event(run, json!({"type": "tool_finished", "name": "read", "result": "fn main() {}"}))
            .await;
        host.event(run, json!({"type": "log", "source": "host", "text": "request failed (busy); retrying in 2 s"}))
            .await;
        host.event(run, json!({"type": "something new", "text": "not shown"})).await;
        host.event(run, json!({"type": "thought", "text": "That"})).await;
        host.event(run, json!({"type": "text", "text": "Fixed.\n"})).await;
        host.event(run, json!({"type": "turn", "usage": {"input": 5, "output": 2, "cache_read": 100}, "context": 150, "window": 200000}))
            .await;
        host.ended(run, "done").await;

        // The front end ends with its run, which closes the connection.
        assert_eq!(host.next().await, None);
    })
    .await;

    assert_eq!(ended.unwrap(), 0);

    // The model's text is all that goes to stdout, each piece of it on
    // lines of its own.
    assert_eq!(shown.out, "Let me look\nFixed.\n");

    assert_eq!(
        shown.status,
        "context: instructions, skills\n\
         The test fails.\n\
         web search: err\n\
         > bash cargo test\n\
         \x20 failed: error: it failed\n\
         > read src/lib.rs\n\
         request failed (busy); retrying in 2 s\n\
         That\n\
         session: ab12cd34\n\
         tokens: 105 in, 100 cached, 6 out\n\
         context 0% of 200k\n"
    );
}

#[tokio::test]
async fn a_run_left_unfinished_is_continued_when_the_person_asked() {
    let (ended, shown) = stage(SILENT, true, async |mut host: Host, _person| {
        host.hello(json!({"resume": true, "session": "ab12cd34"}))
            .await;

        let (run, asked) = host.asked().await;

        assert_eq!(asked, json!({"resume": true}));

        host.send(json!({"jsonrpc": "2.0", "id": run, "result": {
            "status": "failed",
            "error": "the provider did not answer",
            "session": "ab12cd34",
        }}))
        .await;
    })
    .await;

    assert_eq!(ended.unwrap(), 1);
    assert_eq!(shown.out, "");

    assert_eq!(
        shown.status,
        "session: ab12cd34\ntokens: 0 in, 0 cached, 0 out\nrumbo: the provider did not answer\n"
    );
}

#[tokio::test]
async fn what_is_piped_in_is_the_objective() {
    let piped: &[u8] = b"\n  summarize this\nand that  \n";

    let (ended, shown) = stage(piped, false, async |mut host: Host, _person| {
        host.hello(json!({})).await;

        let (run, asked) = host.asked().await;

        assert_eq!(asked, json!({"objective": "summarize this\nand that"}));

        host.event(run, json!({"type": "text", "text": "A summary."}))
            .await;
        host.ended(run, "done").await;
    })
    .await;

    assert_eq!(ended.unwrap(), 0);
    assert_eq!(shown.out, "A summary.\n");

    // With nothing piped in there is nothing to do, and no run is asked.
    let (ended, shown) = stage(SILENT, false, async |mut host: Host, _person| {
        host.hello(json!({})).await;

        assert_eq!(host.next().await, None);
    })
    .await;

    assert_eq!(ended.unwrap(), 1);
    assert_eq!(shown.status, "rumbo: no objective given\n");
}

#[tokio::test]
async fn a_person_at_the_terminal_is_asked_for_one_objective_after_another() {
    let typed: &[u8] = b"first\n\n  second  \n";

    let (ended, shown) = stage(typed, true, async |mut host: Host, _person| {
        host.hello(json!({"model": ""})).await;

        // A run the host does not take does not end the prompt.
        let (run, asked) = host.asked().await;

        assert_eq!(asked, json!({"objective": "first"}));

        host.send(json!({"jsonrpc": "2.0", "id": run, "error": {
            "code": -32602,
            "message": "no model is chosen; give the run one with model",
        }}))
        .await;

        let (run, asked) = host.asked().await;

        assert_eq!(asked, json!({"objective": "second"}));

        host.event(run, json!({"type": "text", "text": "Done."}))
            .await;
        host.ended(run, "done").await;

        assert_eq!(host.next().await, None);
    })
    .await;

    // The input ended, which is how a person leaves.
    assert_eq!(ended.unwrap(), 0);
    assert_eq!(shown.out, "Done.\n");

    assert_eq!(
        shown.status,
        "\n> rumbo: no model is chosen; give the run one with model\n\
         \n> \n> session: ab12cd34\ntokens: 0 in, 0 cached, 0 out\n\
         \n> \n"
    );
}

#[tokio::test]
async fn an_interrupt_cancels_the_run_and_between_runs_ends_the_prompt() {
    let (ended, shown) = stage(SILENT, true, async |mut host: Host, person: Person| {
        host.hello(json!({"objective": "take your time"})).await;

        let (run, _) = host.asked().await;

        host.event(run, json!({"type": "text", "text": "Working"}))
            .await;
        person.interrupt.send(()).await.unwrap();

        // The run is the host's to stop, and it still ends by its answer.
        let cancel = host.next().await.unwrap();

        assert_eq!(cancel["method"], "cancel");
        assert_eq!(cancel["params"], json!({"run": run}));
        assert!(cancel.get("id").is_none());

        host.ended(run, "cancelled").await;
    })
    .await;

    assert_eq!(ended.unwrap(), 130);
    assert_eq!(shown.out, "Working\n");

    assert_eq!(
        shown.status,
        "session: ab12cd34\ntokens: 0 in, 0 cached, 0 out\ncancelled\n"
    );

    // At the prompt there is no run to cancel, and the person leaves.
    let (waiting, _typing) = tokio::io::duplex(64);

    let (ended, shown) = stage(waiting, true, async |mut host: Host, person: Person| {
        host.hello(json!({})).await;
        person.interrupt.send(()).await.unwrap();

        assert_eq!(host.next().await, None);
    })
    .await;

    assert_eq!(ended.unwrap(), 130);
    assert_eq!(shown.status, "\n> \n");
}

#[tokio::test]
async fn a_host_it_cannot_be_the_front_end_of_is_told_why() {
    let (ended, shown) = stage(SILENT, true, async |mut host: Host, _person| {
        let refused = host
            .hello(json!({"config": {"theme": "dark", "colors": true}}))
            .await;

        assert_eq!(
            refused["error"]["message"],
            "plain has no configuration, and was given colors, theme; take it out of \
             frontends.plain.config"
        );
    })
    .await;

    assert!(matches!(ended, Err(Error::Config(_))));
    assert_eq!(shown.status, "");

    let (ended, _) = stage(SILENT, true, async |mut host: Host, _person| {
        let refused = host.hello(json!({"protocol": 4})).await;

        assert_eq!(
            refused["error"]["message"],
            "plain speaks version 3 of the protocol, and the host speaks version 4"
        );
    })
    .await;

    assert!(matches!(ended, Err(Error::Version { host: 4, .. })));

    // A host that goes away is not a run that ended.
    let (ended, _) = stage(SILENT, true, async |mut host: Host, _person| {
        host.hello(json!({"objective": "go", "config": {}})).await;
        host.asked().await;
    })
    .await;

    assert!(matches!(ended, Err(Error::Closed)));
}
