//! The terminal reader lends its terminal to the editor only on Ctrl+G.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc;
use std::time::{SystemTime, UNIX_EPOCH};

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use tokio::sync::oneshot;

pub(crate) struct Request {
    pub draft: String,
    pub reply: oneshot::Sender<io::Result<String>>,
}

pub(crate) type Editor = mpsc::Sender<Option<Request>>;

pub(crate) fn requested(event: &Event) -> bool {
    matches!(event, Event::Key(key) if key.kind == KeyEventKind::Press
        && key.modifiers == KeyModifiers::CONTROL && key.code == KeyCode::Char('g'))
}

struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("draft.md"));
        let _ = fs::remove_dir(&self.0);
    }
}

pub(crate) fn edit(editor: &str, draft: &str) -> io::Result<String> {
    let mut parts = editor.split_whitespace();
    let executable = parts
        .next()
        .ok_or_else(|| io::Error::other("Set EDITOR to a terminal editor first"))?;

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("rumbo-{}-{nonce}", std::process::id()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
    }
    #[cfg(not(unix))]
    fs::create_dir(&dir)?;

    let temporary = Temporary(dir);
    let path = temporary.0.join("draft.md");
    fs::write(&path, draft)?;

    // No shell: neither the draft nor the temporary path is a command.
    let status = Command::new(executable).args(parts).arg(&path).status()?;
    if !status.success() {
        return Err(io::Error::other(
            "Editor exited unsuccessfully; draft unchanged",
        ));
    }
    let mut text = fs::read_to_string(path)?.replace("\r\n", "\n");
    if !draft.ends_with('\n') && text.ends_with('\n') {
        text.pop();
    }
    Ok(crate::text::clean(&text))
}
