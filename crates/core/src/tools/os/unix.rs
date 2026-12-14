use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use tokio::process::Command;

use super::Shell;

/// bash, which every Unix that rumbo runs on has.
pub(crate) const SHELL: Shell = Shell {
    name: "bash",
    program: "bash",
    args: &["-c"],
    prefix: "",
    crlf: false,
};

/// Makes `command` start in a process group of its own, so the terminal's
/// Ctrl-C does not reach it and `kill` stops what it started too.
pub(crate) fn own(command: &mut Command) {
    command.process_group(0);
}

/// Stops at once the group that the process `pid` leads.
pub(crate) fn kill(pid: u32) {
    if let Ok(pid) = i32::try_from(pid) {
        let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
    }
}

/// The command that stops the group `group`, for the model to run.
pub(crate) fn stop_hint(group: u32) -> String {
    format!("kill -- -{group}")
}
