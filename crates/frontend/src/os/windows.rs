use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawHandle, OwnedHandle};

use interprocess::os::windows::unnamed_pipe::CreationOptions;
use tokio::process::{Child, Command};

/// The variable that names the handles a front end reads the protocol
/// from and writes it to, in decimal: `<read>,<write>`.
const HANDLES_ENV: &str = "RUMBO_FRONTEND_HANDLES";

/// Starts `command` with its ends of the protocol as two handles it
/// inherits, named in its environment, and returns it with the host's
/// ends: what the host reads, and what it writes. Windows passes a program
/// no file descriptor past stderr.
pub(crate) fn start(mut command: Command) -> io::Result<(Child, File, File)> {
    let (host_writes, frontend_reads) = pipe()?;
    let (frontend_writes, host_reads) = pipe()?;

    // A program inherits every handle of the host that can be inherited,
    // so the host's ends are copies that cannot: a front end that held
    // them too would never read the end of the connection.
    let host_reads = host_reads.try_clone()?;
    let host_writes = host_writes.try_clone()?;

    command.env(
        HANDLES_ENV,
        format!(
            "{},{}",
            frontend_reads.as_raw_handle() as usize,
            frontend_writes.as_raw_handle() as usize
        ),
    );

    // The front end's ends are closed in the host when this returns, so no
    // program started later inherits them.
    let child = command.spawn()?;

    Ok((child, File::from(host_reads), File::from(host_writes)))
}

/// A pipe whose two ends a program the host starts inherits: what is
/// written to the first is read from the second.
fn pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (sender, receiver) = CreationOptions::new().inheritable(true).create()?;

    Ok((sender.into(), receiver.into()))
}
