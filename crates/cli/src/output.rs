use std::io::{self, Write};

use crate::error::Error;

/// Writes `text` and the end of its line to stdout. Whoever reads it may
/// have had enough, as `head` does, which is no failure.
pub fn say(text: &str) -> Result<(), Error> {
    stream(|out| Ok(writeln!(out, "{text}")?))
}

/// Stops producing output as soon as the reader closes its pipe.
pub fn stream(write: impl FnOnce(&mut dyn Write) -> Result<(), Error>) -> Result<(), Error> {
    let mut stdout = io::BufWriter::new(io::stdout().lock());

    match write(&mut stdout).and_then(|()| Ok(stdout.flush()?)) {
        Err(Error::Io(error) | Error::Session(rumbo_session::SessionError::Io(error)))
            if error.kind() == io::ErrorKind::BrokenPipe =>
        {
            Ok(())
        }
        result => result,
    }
}
