use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

/// Windows' CREATE_NEW_PROCESS_GROUP.
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// Makes `command` start in a console process group of its own, so the
/// console's Ctrl-C does not reach it. It is called before the command
/// starts.
pub fn own(command: &mut Command) {
    command.creation_flags(CREATE_NEW_PROCESS_GROUP);
}

/// Stops at once the process `pid` and every process it started. Windows has
/// no signal for a group, so taskkill, which every Windows has, walks the
/// tree.
pub fn kill(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}
