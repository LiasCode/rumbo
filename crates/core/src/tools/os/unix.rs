use super::Shell;

/// bash, which every Unix that rumbo runs on has.
pub(crate) const SHELL: Shell = Shell {
    name: "bash",
    program: "bash",
    args: &["-c"],
    prefix: "",
    crlf: false,
};

/// The command that stops the group `group`, for the model to run.
pub(crate) fn stop_hint(group: u32) -> String {
    format!("kill -- -{group}")
}
