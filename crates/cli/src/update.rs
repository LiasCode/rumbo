//! Reuse the installer shipped with this binary, not a script fetched from main.
use std::env;
use std::process::Command;

use crate::error::Error;

pub fn run(version: Option<String>) -> Result<i32, Error> {
    let mut command = installer();
    command.env("RUMBO_UPDATE_FROM", env::current_exe()?);
    command.env("RUMBO_VERSION", version.unwrap_or_default());

    Ok(command.status()?.code().unwrap_or(1))
}

#[cfg(unix)]
fn installer() -> Command {
    let mut shell = Command::new("/bin/sh");
    shell.args(["-c", include_str!("../../../install.sh")]);

    shell
}

#[cfg(windows)]
fn installer() -> Command {
    let mut shell = Command::new("powershell.exe");
    shell.env("RUMBO_INSTALL_SCRIPT", include_str!("../../../install.ps1"));
    shell.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "& ([scriptblock]::Create($env:RUMBO_INSTALL_SCRIPT))",
    ]);

    shell
}
