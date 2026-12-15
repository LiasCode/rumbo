//! What keeping sessions needs of the system that differs between systems:
//! which file a process locks to have a session for itself, and how the
//! directory of a session it holds is renamed.

use std::fs::{File, TryLockError};
use std::io;
use std::path::Path;

/// A session this process has for itself, until it is dropped or the
/// process ends, however it ends.
#[derive(Debug)]
pub(crate) struct Held {
    /// The file of the entries, open to read and to append.
    pub entries: File,
    /// The file that is locked, where it is not the entries themselves.
    #[cfg(windows)]
    _beside: File,
}

/// Takes the session whose directory is `dir` and whose entries are the
/// open file `entries` for this process alone. It fails at once with
/// `WouldBlock` when another open file holds the session.
///
/// The lock is on the entries themselves, as rumbo has always taken it.
#[cfg(unix)]
pub(crate) fn hold(_dir: &Path, entries: File) -> io::Result<Held> {
    lock(&entries)?;

    Ok(Held { entries })
}

/// On Windows a locked file cannot be read or written through another open
/// file, which listing the sessions does, so the lock is on a file beside
/// the entries that holds nothing.
#[cfg(windows)]
pub(crate) fn hold(dir: &Path, entries: File) -> io::Result<Held> {
    let beside = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("lock"))?;

    lock(&beside)?;

    Ok(Held {
        entries,
        _beside: beside,
    })
}

/// Renames the directory `dir` of a session to `doomed`, to delete it. It
/// is held meanwhile, so no process starts to work in it.
#[cfg(unix)]
pub(crate) fn take_away(held: Held, dir: &Path, doomed: &Path) -> io::Result<()> {
    let renamed = std::fs::rename(dir, doomed);

    drop(held);

    renamed
}

/// Windows renames no directory with a file open in it, so the session is
/// let go of first. That leaves no moment for another process to start in
/// it: while one has a file of it open, the rename is refused, which is the
/// session being in use.
#[cfg(windows)]
pub(crate) fn take_away(held: Held, dir: &Path, doomed: &Path) -> io::Result<()> {
    drop(held);

    std::fs::rename(dir, doomed).map_err(|error| match error.kind() {
        io::ErrorKind::PermissionDenied => io::ErrorKind::WouldBlock.into(),
        _ => error,
    })
}

fn lock(file: &File) -> io::Result<()> {
    file.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => io::ErrorKind::WouldBlock.into(),
        TryLockError::Error(error) => error,
    })
}
