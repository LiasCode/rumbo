//! What keeping sessions needs of the system that differs between systems:
//! which file a process locks to have a session for itself.

use std::fs::{File, TryLockError};
use std::io;
use std::path::Path;

/// Takes the session whose directory is `dir` and whose entries are the
/// open file `entries` for this process alone, until what it returns and
/// `entries` are both closed, or the process ends, however it ends. It
/// fails at once with `WouldBlock` when another open file holds the session.
///
/// The lock is on the entries themselves, as rumbo has always taken it.
#[cfg(unix)]
pub(crate) fn hold(_dir: &Path, entries: &File) -> io::Result<Option<File>> {
    lock(entries)?;

    Ok(None)
}

/// On Windows a locked file cannot be read or written through another open
/// file, which listing the sessions does, so the lock is on a file beside
/// the entries that holds nothing.
#[cfg(windows)]
pub(crate) fn hold(dir: &Path, _entries: &File) -> io::Result<Option<File>> {
    let beside = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("lock"))?;

    lock(&beside)?;

    Ok(Some(beside))
}

fn lock(file: &File) -> io::Result<()> {
    file.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => io::ErrorKind::WouldBlock.into(),
        TryLockError::Error(error) => error,
    })
}
