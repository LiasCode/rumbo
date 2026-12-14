//! What differs between operating systems, kept here so the tools are the
//! same on all of them: the shell the shell tool runs, and how a program is
//! started in a group of its own and that group stopped.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use tokio::process::Command;

#[cfg(unix)]
pub(crate) use unix::{SHELL, kill, own, stop_hint};
#[cfg(windows)]
pub(crate) use windows::{SHELL, kill, own, stop_hint};

/// The shell the system has.
pub(crate) struct Shell {
    /// The tool's name, and the shell's.
    pub name: &'static str,
    program: &'static str,
    /// What the program is given before a command, to run it.
    args: &'static [&'static str],
    /// What goes before every command.
    prefix: &'static str,
    /// Whether the shell ends its lines with CR LF, which the model is given
    /// as LF.
    crlf: bool,
}

impl Shell {
    /// The command that runs `line` with the shell.
    pub fn command(&self, line: &str) -> Command {
        let mut command = Command::new(self.program);

        command
            .args(self.args)
            .arg(format!("{}{line}", self.prefix));

        command
    }

    /// Gives output with its lines ended as the model reads them.
    pub fn lines(&self, output: String) -> String {
        if self.crlf {
            return output.replace("\r\n", "\n");
        }

        output
    }
}
