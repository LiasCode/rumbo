use std::process::Stdio;

use tokio::process::Command;

use super::Shell;

/// Windows PowerShell, which every Windows has. Its output is set to UTF-8
/// first, since a pipe otherwise gets the console's code page, and its lines
/// end with CR LF.
pub(crate) const SHELL: Shell = Shell {
    name: "powershell",
    program: "powershell.exe",
    args: &["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"],
    prefix: "[Console]::OutputEncoding = [Text.Encoding]::UTF8; ",
    crlf: true,
};

/// Windows' CREATE_NEW_PROCESS_GROUP.
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// Makes `command` start in a console process group of its own, so the
/// console's Ctrl-C does not reach it.
pub(crate) fn own(command: &mut Command) {
    command.creation_flags(CREATE_NEW_PROCESS_GROUP);
}

/// Stops at once the process `pid` and every process it started. Windows has
/// no signal for a group, so taskkill, which every Windows has, walks the
/// tree.
pub(crate) fn kill(pid: u32) {
    let _ = std::process::Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// The command that stops the group `group`, for the model to run.
pub(crate) fn stop_hint(group: u32) -> String {
    format!("taskkill /T /F /PID {group}")
}
