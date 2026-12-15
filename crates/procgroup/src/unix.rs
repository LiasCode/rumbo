use std::os::unix::process::CommandExt;
use std::process::Command;

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

/// Makes `command` start in a process group of its own, so the terminal's
/// Ctrl-C does not reach it and [`kill`] stops what it started too. It is
/// called before the command starts.
pub fn own(command: &mut Command) {
    command.process_group(0);
}

/// Stops at once the group that the process `pid` leads.
pub fn kill(pid: u32) {
    if let Ok(pid) = i32::try_from(pid) {
        let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
    }
}
