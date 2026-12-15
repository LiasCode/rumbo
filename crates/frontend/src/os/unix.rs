use std::fs::File;
use std::io;
use std::os::fd::{OwnedFd, RawFd};

use command_fds::{CommandFdExt, FdMapping};
use tokio::process::{Child, Command};

/// The file descriptors a front end reads the protocol from and writes it
/// to.
const READ_FD: RawFd = 3;
const WRITE_FD: RawFd = 4;

/// Starts `command` with its ends of the protocol as the file descriptors
/// 3 and 4, and returns it with the host's ends: what the host reads, and
/// what it writes.
pub(crate) fn start(mut command: Command) -> io::Result<(Child, File, File)> {
    let (frontend_reads, host_writes) = io::pipe()?;
    let (host_reads, frontend_writes) = io::pipe()?;

    let passed = vec![
        FdMapping {
            parent_fd: frontend_reads.into(),
            child_fd: READ_FD,
        },
        FdMapping {
            parent_fd: frontend_writes.into(),
            child_fd: WRITE_FD,
        },
    ];

    command.fd_mappings(passed).map_err(io::Error::other)?;

    // The command holds the front end's ends, and is dropped here, which
    // closes the host's copies of them: the host then reads the end of the
    // connection when the front end goes away.
    let child = command.spawn()?;

    Ok((
        child,
        File::from(OwnedFd::from(host_reads)),
        File::from(OwnedFd::from(host_writes)),
    ))
}
