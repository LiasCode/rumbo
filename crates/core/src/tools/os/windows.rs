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

/// The command that stops the group `group`, for the model to run.
pub(crate) fn stop_hint(group: u32) -> String {
    format!("taskkill /T /F /PID {group}")
}
