use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use rumbo_core::tools::Tools;
use rumbo_core::{CancellationToken, Person, Tool, ToolError, Work};
use serde_json::json;

async fn call(
    tool: &Arc<dyn Tool>,
    dir: &Path,
    args: serde_json::Value,
) -> Result<String, ToolError> {
    call_until(tool, dir, args, &CancellationToken::new()).await
}

async fn call_until(
    tool: &Arc<dyn Tool>,
    dir: &Path,
    args: serde_json::Value,
    cancel: &CancellationToken,
) -> Result<String, ToolError> {
    let work = Work {
        dir,
        cancel,
        person: &Nobody,
    };

    tool.run(&work, &args.to_string())
        .await
        .map(|output| output.text)
}

/// A tool of rumbo's own neither tells nor asks a person anything.
struct Nobody;

#[async_trait]
impl Person for Nobody {
    fn tell(&self, _text: &str) {}

    async fn ask(&self, _question: &str, _secret: bool) -> Result<String, String> {
        Err("there is nobody to ask".to_string())
    }
}

/// The error a call was expected to fail with, in the words the model reads.
fn failure(result: Result<String, ToolError>) -> String {
    result.expect_err("the call should fail").to_string()
}

#[test]
fn the_tools_are_declared_in_an_order_that_does_not_change() {
    let names: Vec<String> = Tools::new()
        .all()
        .iter()
        .map(|tool| tool.def().name)
        .collect();

    let shell = if cfg!(windows) { "powershell" } else { "bash" };

    assert_eq!(names, ["read", "write", "edit", shell]);
}

#[tokio::test]
async fn edit_requires_a_unique_match() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    let edit = &Tools::new().all()[2];

    std::fs::write(&path, "one\ntwo\none\n").unwrap();

    let ambiguous = call(
        edit,
        dir.path(),
        json!({"path": "a.txt", "old": "one", "new": "1"}),
    )
    .await;

    assert!(failure(ambiguous).contains("occurs 2 times"));

    call(
        edit,
        dir.path(),
        json!({"path": "a.txt", "old": "two", "new": "2"}),
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\n2\none\n");

    let every = call(
        edit,
        dir.path(),
        json!({"path": "a.txt", "old": "one", "new": "1", "all": true}),
    )
    .await
    .unwrap();

    assert_eq!(every, "edited a.txt (2 replacement(s))");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "1\n2\n1\n");

    let missing = call(
        edit,
        dir.path(),
        json!({"path": "a.txt", "old": "three", "new": "3"}),
    )
    .await;

    assert!(failure(missing).contains("was not found"));
}

#[tokio::test]
async fn read_returns_windows() {
    let dir = tempfile::tempdir().unwrap();
    let read = &Tools::new().all()[0];

    std::fs::write(dir.path().join("a.txt"), "1\n2\n3\n4\n").unwrap();

    let window = call(
        read,
        dir.path(),
        json!({"path": "a.txt", "offset": 2, "limit": 2}),
    )
    .await
    .unwrap();

    assert_eq!(window, "2\n3\n[lines 2-3 of 4; continue with offset 4]");

    let rest = call(read, dir.path(), json!({"path": "a.txt", "offset": 4}))
        .await
        .unwrap();

    assert_eq!(rest, "4");

    let past = call(read, dir.path(), json!({"path": "a.txt", "offset": 9})).await;

    assert!(failure(past).contains("past the end of the file (4 lines)"));
}

#[tokio::test]
async fn read_defaults_to_a_small_window() {
    let dir = tempfile::tempdir().unwrap();
    let read = &Tools::new().all()[0];

    std::fs::write(dir.path().join("big.txt"), "line\n".repeat(3000)).unwrap();

    let window = call(read, dir.path(), json!({"path": "big.txt"}))
        .await
        .unwrap();

    assert!(window.ends_with("[lines 1-500 of 3000; continue with offset 501]"));

    // A large limit is capped.
    let window = call(read, dir.path(), json!({"path": "big.txt", "limit": 9000}))
        .await
        .unwrap();

    assert!(window.ends_with("[lines 1-2000 of 3000; continue with offset 2001]"));
}

// Read does not tell kinds of file apart: what is not text is read as text
// too, with what is not UTF-8 replaced.
#[tokio::test]
async fn read_reads_every_file_as_text() {
    let dir = tempfile::tempdir().unwrap();
    let read = &Tools::new().all()[0];

    std::fs::write(dir.path().join("data.bin"), b"caf\xe9\0end\n").unwrap();

    let content = call(read, dir.path(), json!({"path": "data.bin"}))
        .await
        .unwrap();

    assert_eq!(content, "caf\u{fffd}\0end");
}

#[tokio::test]
async fn edit_leaves_what_it_does_not_replace_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data.bin");
    let edit = &Tools::new().all()[2];

    std::fs::write(&path, b"caf\xe9 one\n").unwrap();

    call(
        edit,
        dir.path(),
        json!({"path": "data.bin", "old": "one", "new": "two"}),
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read(&path).unwrap(), b"caf\xe9 two\n");
}

// A file is not replaced whole by a model that does not know what is in it.
#[tokio::test]
async fn write_needs_to_know_the_file_it_replaces() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.txt");
    let tools = Tools::new().all();
    let (read, write, edit) = (&tools[0], &tools[1], &tools[2]);

    std::fs::write(&path, "the user's notes\n").unwrap();

    let unread = call(
        write,
        dir.path(),
        json!({"path": "notes.txt", "content": "mine"}),
    )
    .await;

    assert!(failure(unread).contains("have not read it"));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "the user's notes\n"
    );

    // A new file needs nothing, and can be rewritten by the model that made
    // it, however it names it.
    for (name, content) in [
        ("new/file.txt", "first"),
        ("./new/../new/file.txt", "second"),
    ] {
        call(write, dir.path(), json!({"path": name, "content": content}))
            .await
            .unwrap();
    }

    assert_eq!(
        std::fs::read_to_string(dir.path().join("new").join("file.txt")).unwrap(),
        "second"
    );

    call(read, dir.path(), json!({"path": "notes.txt"}))
        .await
        .unwrap();

    // Someone else changes the file after the model read it.
    std::fs::write(&path, "the user's notes, with more\n").unwrap();

    let changed = call(
        write,
        dir.path(),
        json!({"path": "notes.txt", "content": "mine"}),
    )
    .await;

    assert!(failure(changed).contains("changed since"));

    // An edit is guarded by its exact match, and leaves the file known.
    call(
        edit,
        dir.path(),
        json!({"path": "notes.txt", "old": "with more", "new": "edited"}),
    )
    .await
    .unwrap();

    call(
        write,
        dir.path(),
        json!({"path": "notes.txt", "content": "mine"}),
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");
}

#[tokio::test]
async fn arguments_that_do_not_fit_are_told_to_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let read = &Tools::new().all()[0];

    let wrong = call(read, dir.path(), json!({"path": 7})).await;

    assert!(failure(wrong).starts_with("invalid arguments: "));

    let none = call(read, dir.path(), json!({})).await;

    assert_eq!(failure(none), "path is required");
}

#[cfg(unix)]
mod bash {
    use std::time::{Duration, Instant};

    use nix::sys::signal::killpg;
    use nix::unistd::Pid;

    use super::*;

    /// How much of a command's output the model is given.
    const OUTPUT_BYTES: usize = 12_000;

    /// Whether any process of the group is still there.
    fn runs(group: i32) -> bool {
        killpg(Pid::from_raw(group), None).is_ok()
    }

    /// Whether the group goes within a moment: the system takes one to
    /// forget a process that was stopped.
    async fn stops(group: i32) -> bool {
        for _ in 0..50 {
            if !runs(group) {
                return true;
            }

            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        false
    }

    /// The path that follows `before` in `output`, up to `after`.
    fn path_in<'a>(output: &'a str, before: &str, after: &str) -> &'a str {
        let (_, rest) = output.split_once(before).expect("the output names no file");

        rest.split_once(after).map_or(rest, |(path, _)| path)
    }

    #[tokio::test]
    async fn bash_returns_the_output_in_the_order_it_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let bash = &Tools::new().all()[3];

        let output = call(
            bash,
            dir.path(),
            json!({"command": "echo one; echo two >&2; echo three; pwd"}),
        )
        .await
        .unwrap();

        let here = dir.path().canonicalize().unwrap();

        assert_eq!(output, format!("one\ntwo\nthree\n{}", here.display()));

        let quiet = call(bash, dir.path(), json!({"command": "true"}))
            .await
            .unwrap();

        assert_eq!(quiet, "[no output]");
    }

    #[tokio::test]
    async fn bash_reports_failure_and_keeps_the_tail() {
        let dir = tempfile::tempdir().unwrap();
        let bash = &Tools::new().all()[3];

        let failed =
            failure(call(bash, dir.path(), json!({"command": "echo before; exit 3"})).await);

        assert_eq!(failed, "before\n[exit status 3]");

        let output = call(bash, dir.path(), json!({"command": "seq 1 5000"}))
            .await
            .unwrap();

        // Long output keeps its beginning and its end, and the rest is in a
        // file.
        assert!(output.len() <= OUTPUT_BYTES + 300);
        assert!(output.starts_with("1\n2\n") && output.ends_with("\n5000"));

        let saved = std::fs::read_to_string(path_in(&output, "lines, is in ", ";")).unwrap();

        assert_eq!(saved.matches('\n').count(), 4999);

        // Every line break but the one after the marker ends a line of
        // output.
        let shown = output.matches('\n').count();
        let omitted: usize = path_in(&output, "[... ", " lines omitted").parse().unwrap();

        assert_eq!(shown + omitted, 5000);
    }

    #[tokio::test]
    async fn a_timeout_stops_the_command_and_what_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let bash = &Tools::new().all()[3];
        let started = Instant::now();

        let timed_out = call(
            bash,
            dir.path(),
            json!({"command": "echo $$; sleep 30 & sleep 30", "timeout": 1}),
        )
        .await;

        let message = failure(timed_out);
        let group: i32 = message.lines().next().unwrap().parse().unwrap();

        assert!(message.ends_with("[timed out after 1 seconds]"));
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(stops(group).await);
    }

    #[tokio::test]
    async fn a_cancel_stops_the_command_and_keeps_what_it_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let bash = &Tools::new().all()[3];
        let cancel = CancellationToken::new();
        let later = cancel.clone();
        let started = Instant::now();

        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            later.cancel();
        });

        let cancelled = call_until(
            bash,
            dir.path(),
            json!({"command": "echo working; sleep 30"}),
            &cancel,
        )
        .await;

        assert_eq!(failure(cancelled), "working\n[cancelled]");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn a_background_command_returns_at_once_and_is_stopped_with_the_tools() {
        let dir = tempfile::tempdir().unwrap();
        let tools = Tools::new();
        let bash = &tools.all()[3];
        let started = Instant::now();

        let output = call(
            bash,
            dir.path(),
            json!({"command": "echo serving; sleep 60", "background": true}),
        )
        .await
        .unwrap();

        assert!(started.elapsed() < Duration::from_secs(5));

        let group: i32 = path_in(&output, "as process group ", ".").parse().unwrap();
        let log = path_in(&output, "Its output is in ", ". Stop it").to_string();

        assert!(output.ends_with(&format!("Stop it with: kill -- -{group}")));
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "serving\n");
        assert!(runs(group));

        tools.close();

        assert!(stops(group).await);
        assert!(!Path::new(&log).exists());

        // A command that fails at once is reported as a failure, not as
        // started.
        let failed = failure(
            call(
                bash,
                dir.path(),
                json!({"command": "no-such-command-here", "background": true}),
            )
            .await,
        );

        assert!(
            failed.contains("not found") && failed.contains("[ended at once: exit status 127]")
        );
    }

    // What the tools save for the model goes with them: the whole of a long
    // output is kept in a directory of their own until they are closed, and
    // then nothing is left.
    #[tokio::test]
    async fn saved_output_is_removed_with_the_tools() {
        let dir = tempfile::tempdir().unwrap();
        let tools = Tools::new();
        let bash = tools.all().remove(3);

        let output = call(&bash, dir.path(), json!({"command": "seq 1 20000"}))
            .await
            .unwrap();

        let saved = Path::new(path_in(&output, " lines, is in ", ";")).to_path_buf();
        let kept_in = saved.parent().unwrap().to_path_buf();

        assert!(
            kept_in
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("rumbo-")
        );
        assert!(
            std::fs::read_to_string(&saved)
                .unwrap()
                .ends_with("\n20000")
        );

        // Nothing is left either when the tools are dropped without being
        // closed.
        drop(tools);
        drop(bash);

        assert!(!kept_in.exists());
    }
}

#[cfg(windows)]
mod powershell {
    use super::*;

    #[tokio::test]
    async fn powershell_runs_a_command_and_reports_its_failure() {
        let dir = tempfile::tempdir().unwrap();
        let shell = &Tools::new().all()[3];

        let output = call(shell, dir.path(), json!({"command": "Write-Output 'café'"}))
            .await
            .unwrap();

        assert_eq!(output, "café");

        let failed = failure(
            call(
                shell,
                dir.path(),
                json!({"command": "Write-Output before; exit 3"}),
            )
            .await,
        );

        assert_eq!(failed, "before\n[exit status 3]");
    }
}
