use std::io;
use std::process::{Command, Stdio};
use std::thread;

/// Opens `address` in the person's browser, where there is one to open.
///
/// What opens it is in a group of its own, so a browser that starts with it
/// stays when the program that asked for it is stopped, and it says nothing,
/// since a provider's standard output is the protocol's.
pub fn open(address: &str) -> io::Result<()> {
    let mut command = opener()?;

    command
        .arg(address)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    rumbo_procgroup::own(&mut command);

    let mut opening = command.spawn()?;

    // Nobody waits for it, but a process that ended stays until someone did.
    thread::spawn(move || opening.wait());

    Ok(())
}

#[cfg(target_os = "macos")]
fn opener() -> io::Result<Command> {
    Ok(Command::new("open"))
}

/// It is not cmd's start, which would cut the address at its first &.
#[cfg(windows)]
fn opener() -> io::Result<Command> {
    let mut command = Command::new("rundll32");

    command.arg("url.dll,FileProtocolHandler");

    Ok(command)
}

/// Only a graphical session has one: without it, xdg-open may start one that
/// runs in the terminal.
#[cfg(not(any(target_os = "macos", windows)))]
fn opener() -> io::Result<Command> {
    let is_graphical = ["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));

    if !is_graphical {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "there is no browser here to open",
        ));
    }

    Ok(Command::new("xdg-open"))
}
