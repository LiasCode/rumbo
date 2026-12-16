use std::io;
use std::process::Stdio;
use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// Is told what a program writes to its stderr, a line at a time: its
/// diagnostics, which are for the person.
pub type Diagnostics = Arc<dyn Fn(&str) + Send + Sync>;

/// A program that was started to be spoken to over its stdin and stdout.
pub struct Piped {
    pub child: Child,
    /// The system's id of the process, which leads its group.
    pub pid: u32,
    pub stdin: ChildStdin,
    pub stdout: ChildStdout,
}

/// Starts `program` in a group of its own, to be spoken to over its stdin
/// and stdout. What it writes to its stderr goes to `diagnostics`.
pub fn piped(program: &str, args: &[String], diagnostics: Diagnostics) -> io::Result<Piped> {
    let mut starting = Command::new(program);

    starting
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // It never outlives the host, however the host ends.
        .kill_on_drop(true);

    // The terminal's Ctrl-C does not reach it: the host cancels what it
    // does through the protocol instead.
    crate::own(starting.as_std_mut());

    let mut child = starting.spawn()?;

    let (Some(pid), Some(stdin), Some(stdout), Some(stderr)) = (
        child.id(),
        child.stdin.take(),
        child.stdout.take(),
        child.stderr.take(),
    ) else {
        return Err(io::Error::other("it has no stdin, stdout, or stderr"));
    };

    tokio::spawn(relay(stderr, diagnostics));

    Ok(Piped {
        child,
        pid,
        stdin,
        stdout,
    })
}

/// Passes on what the program writes to its stderr, a line at a time.
async fn relay(stderr: impl AsyncRead + Unpin, diagnostics: Diagnostics) {
    let mut stderr = BufReader::new(stderr);
    let mut line = Vec::new();

    // A line is read as bytes: one that is not UTF-8 is still told.
    while let Ok(count) = stderr.read_until(b'\n', &mut line).await {
        if count == 0 {
            break;
        }

        diagnostics(String::from_utf8_lossy(&line).trim_end_matches(['\n', '\r']));
        line.clear();
    }
}
