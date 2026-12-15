use std::io;

use tokio::fs::File;
use tokio::process::{Child, Command};

use crate::os;

/// A front end the host started. It keeps the terminal the host was
/// started in, to draw on it and read its keys, so the protocol goes
/// apart from it: where the system lets a program be given more than its
/// three streams (`os`).
pub struct Process {
    child: Child,
}

/// The host's ends of the protocol with a front end it started.
pub struct Ends {
    /// What the front end writes.
    pub reader: File,
    /// What the front end reads.
    pub writer: File,
}

/// Starts the program `command` as a front end.
pub fn start(command: &[String]) -> io::Result<(Process, Ends)> {
    let Some((program, args)) = command.split_first() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the command of the front end is empty",
        ));
    };

    let mut starting = Command::new(program);

    starting.args(args);

    let (child, reads, writes) = os::start(starting)?;

    let ends = Ends {
        reader: File::from_std(reads),
        writer: File::from_std(writes),
    };

    Ok((Process { child }, ends))
}

impl Process {
    /// The system's id of the process, until it ends.
    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    /// Waits for the front end to end, and returns its exit code. One the
    /// system stopped has none, and is told as a failure.
    pub async fn wait(mut self) -> i32 {
        match self.child.wait().await {
            Ok(status) => status.code().unwrap_or(1),
            Err(_) => 1,
        }
    }

    /// Stops a front end that did not open the connection.
    pub async fn kill(mut self) {
        let _ = self.child.kill().await;
    }
}
