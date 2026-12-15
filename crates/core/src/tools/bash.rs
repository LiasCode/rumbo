use std::io::{PipeReader, Read as _};
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::clip::clip;
use super::os::{self, SHELL};
use super::state::State;
use super::{decode, schema};
use crate::tool::{Tool, ToolDef, ToolError};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// How long a background command is watched before it is left alone. One
/// that fails at once, such as a mistyped name, is reported like any command
/// instead of as started.
const SETTLE: Duration = Duration::from_secs(1);

/// How long the output of a command that ended is waited for. What it left
/// running may hold the output open, and is not waited for.
const DRAIN: Duration = Duration::from_secs(2);

/// Runs a command in the working directory with the system's shell: bash on
/// Unix, and PowerShell on Windows, where the tool is named after it.
pub(crate) struct Bash {
    state: Arc<State>,
}

impl Bash {
    pub fn new(state: Arc<State>) -> Self {
        Self { state }
    }
}

#[derive(Deserialize)]
struct Input {
    #[serde(default)]
    command: String,
    timeout: Option<i64>,
    background: Option<bool>,
}

#[async_trait]
impl Tool for Bash {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: SHELL.name.to_string(),
            description: format!(
                "Run a {} command in the working directory and return its combined output and exit status. Long output is shortened to its beginning and end, and saved whole to a file you can search. Default timeout is {} seconds. For a server or anything else that keeps running, set background.",
                SHELL.name,
                DEFAULT_TIMEOUT.as_secs()
            ),
            schema: schema(
                json!({
                    "command": {"type": "string", "description": "Command to run"},
                    "timeout": {"type": "integer", "description": "Timeout in seconds"},
                    "background": {"type": "boolean", "description": "Start the command and return at once; its output goes to a file"},
                }),
                &["command"],
            ),
        }
    }

    async fn run(
        &self,
        dir: &Path,
        args: &str,
        cancel: &CancellationToken,
    ) -> Result<String, ToolError> {
        let input: Input = decode(args)?;

        if input.command.trim().is_empty() {
            return Err(ToolError::new("command is required"));
        }

        if input.background.unwrap_or(false) {
            return self.start(dir, &input.command).await;
        }

        let timeout = match input.timeout {
            Some(seconds) if seconds > 0 => {
                Duration::from_secs(seconds.unsigned_abs()).min(MAX_TIMEOUT)
            }
            _ => DEFAULT_TIMEOUT,
        };

        let (output, ended) = shell(dir, &input.command, timeout, cancel)
            .await
            .map_err(could_not_start)?;

        let output = clip(output.trim_end_matches('\n'), &self.state.saved);

        match ended {
            Err(reason) => Err(ToolError::new(format!("{output}\n[{reason}]"))),
            Ok(()) if output.is_empty() => Ok("[no output]".to_string()),
            Ok(()) => Ok(output),
        }
    }
}

impl Bash {
    /// Runs `line` without waiting for it to end. It outlives the call and
    /// the run, and is stopped with the tools.
    async fn start(&self, dir: &Path, line: &str) -> Result<String, ToolError> {
        let (log, path) = self.state.saved.create("rumbo-background-", ".log")?;
        let mut command = SHELL.command(line);

        command
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);

        rumbo_procgroup::own(command.as_std_mut());

        let mut child = command.spawn().map_err(could_not_start)?;

        // The command holds the log open for as long as it is kept.
        drop(command);

        let Some(group) = child.id() else {
            return Err(ToolError::new(
                "the command ended before it could be followed",
            ));
        };

        let Ok(status) = tokio::time::timeout(SETTLE, child.wait()).await else {
            self.state.jobs.add(group);

            // Waited for so the system can forget the process when it ends.
            tokio::spawn(async move {
                let _ = child.wait().await;
            });

            return Ok(format!(
                "started in the background as process group {group}. Its output is in {}. Stop it with: {}",
                path.display(),
                os::stop_hint(group)
            ));
        };

        let output = tokio::fs::read(&path).await.unwrap_or_default();
        let _ = tokio::fs::remove_file(&path).await;

        let output = SHELL.lines(String::from_utf8_lossy(&output).into_owned());
        let output = clip(output.trim_end_matches('\n'), &self.state.saved);

        match ended(status?) {
            Err(reason) => Err(ToolError::new(format!(
                "{output}\n[ended at once: {reason}]"
            ))),
            Ok(()) => Ok(format!("{output}\n[ended at once, successfully]")),
        }
    }
}

/// Runs `line` with the system's shell in `dir` and returns its combined
/// output, and why it failed when it did. The command gets a process group
/// of its own, so a timeout or a cancel also stops the processes it started.
async fn shell(
    dir: &Path,
    line: &str,
    timeout: Duration,
    cancel: &CancellationToken,
) -> std::io::Result<(String, Result<(), String>)> {
    // One pipe for both streams keeps what the command writes in the order
    // it wrote it.
    let (reader, writer) = std::io::pipe()?;
    let mut command = SHELL.command(line);

    command
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer);

    rumbo_procgroup::own(command.as_std_mut());

    let mut child = command.spawn()?;

    // The command holds the pipe open, which would never end, for as long
    // as it is kept.
    drop(command);

    let mut group = Group(child.id());
    let output = Output::collect(reader);

    let result = tokio::select! {
        status = child.wait() => {
            group.release();

            ended(status?)
        }

        _ = tokio::time::sleep(timeout) => {
            group.kill();

            Err(format!("timed out after {} seconds", timeout.as_secs()))
        }

        _ = cancel.cancelled() => {
            group.kill();

            Err("cancelled".to_string())
        }
    };

    // A process that was stopped is waited for, so the system forgets it.
    let _ = child.wait().await;

    Ok((SHELL.lines(output.finish().await), result))
}

/// Why a command that ended failed, when it did.
fn ended(status: ExitStatus) -> Result<(), String> {
    if status.success() {
        return Ok(());
    }

    match status.code() {
        Some(code) => Err(format!("exit status {code}")),
        // A process a signal stopped has no code, and the status says which.
        None => Err(status.to_string()),
    }
}

fn could_not_start(error: std::io::Error) -> ToolError {
    ToolError::new(format!("could not start {}: {error}", SHELL.name))
}

/// The process group of a running command, which is stopped when this is
/// dropped unless it was released: a call that is abandoned leaves nothing
/// running.
struct Group(Option<u32>);

impl Group {
    fn kill(&mut self) {
        if let Some(group) = self.0.take() {
            rumbo_procgroup::kill(group);
        }
    }

    /// Leaves the group alone, as when its command ended by itself.
    fn release(&mut self) {
        self.0 = None;
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}

/// What a command writes, collected by a thread of its own: reading a pipe
/// blocks, and it does so the same way on every system.
struct Output {
    bytes: Arc<Mutex<Vec<u8>>>,
    ended: oneshot::Receiver<()>,
}

impl Output {
    fn collect(mut reader: PipeReader) -> Self {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let (end, ended) = oneshot::channel();
        let collected = bytes.clone();

        std::thread::spawn(move || {
            let mut chunk = [0; 8192];

            loop {
                match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(count) => collected
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .extend_from_slice(&chunk[..count]),
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }

            let _ = end.send(());
        });

        Self { bytes, ended }
    }

    /// Returns what was written, once the command and what it started have
    /// closed their output, or after [`DRAIN`] when something keeps it open.
    async fn finish(self) -> String {
        let _ = tokio::time::timeout(DRAIN, self.ended).await;
        let bytes = self.bytes.lock().unwrap_or_else(PoisonError::into_inner);

        String::from_utf8_lossy(&bytes).into_owned()
    }
}
