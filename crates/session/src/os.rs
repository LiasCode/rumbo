//! What keeping sessions needs of the system that differs between systems:
//! which file a process locks to have a session for itself, and who may
//! read the directories it makes.

use std::fs::{DirBuilder, File, TryLockError};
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

/// Waits until this process has the directory `dir` of a session to change
/// what the session is, and has it until what it returns is dropped. It is
/// apart from holding the session: one that is held can be renamed by
/// another process.
#[cfg(unix)]
pub(crate) fn hold_dir(dir: &Path) -> io::Result<File> {
    let held = File::open(dir)?;

    held.lock()?;

    Ok(held)
}

/// Windows cannot lock a directory, so a file in it that holds nothing
/// stands for it.
#[cfg(windows)]
pub(crate) fn hold_dir(dir: &Path) -> io::Result<File> {
    let held = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("change.lock"))?;

    held.lock()?;

    Ok(held)
}

fn lock(file: &File) -> io::Result<()> {
    file.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => io::ErrorKind::WouldBlock.into(),
        TryLockError::Error(error) => error,
    })
}

/// Makes the directory at `path`, and those above it that are missing, for
/// the user alone where the system has that: sessions hold what a person
/// said.
pub(crate) fn private_dir(path: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();

    builder.recursive(true);

    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);

    builder.create(path)
}
