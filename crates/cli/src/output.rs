use std::io::{self, Write};

use crate::error::Error;

/// Writes `text` and the end of its line to stdout. Whoever reads it may
/// have had enough, as `head` does, which is no failure.
pub fn say(text: &str) -> Result<(), Error> {
    let mut stdout = io::stdout().lock();

    match writeln!(stdout, "{text}").and_then(|()| stdout.flush()) {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => Err(error.into()),
        _ => Ok(()),
    }
}
