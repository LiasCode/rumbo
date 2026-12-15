//! How rumbo changes a file it keeps. A file that is read to be written back
//! is changed while its directory is held ([`hold`]), and the new one takes
//! the place of the old in one step ([`replace`]), so two processes do not
//! lose each other's change, and nobody reads half of one.

use std::fs::{self, DirBuilder, File};
use std::io::{self, Write};
use std::path::Path;

/// Waits until this process has the directory `dir` for itself to change a
/// file in it, and has it until what it returns is dropped, or the process
/// ends, however it ends. It is the directory that is locked, as the rumbo
/// written in Go does, so each waits for the other.
#[cfg(unix)]
pub fn hold(dir: &Path) -> io::Result<File> {
    let held = File::open(dir)?;

    held.lock()?;

    Ok(held)
}

/// Windows cannot lock a directory, so a file in it that holds nothing
/// stands for it.
#[cfg(windows)]
pub fn hold(dir: &Path) -> io::Result<File> {
    let held = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("change.lock"))?;

    held.lock()?;

    Ok(held)
}

/// Writes `contents` as the file at `path`, taking the place of the one
/// there in one step. Who may read a file that was there stays as it was; a
/// new one is for the user alone, where the system has that.
pub fn replace(path: &Path, contents: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut file = tempfile::Builder::new().prefix(".tmp-").tempfile_in(dir)?;

    if let Ok(there) = fs::metadata(path) {
        file.as_file().set_permissions(there.permissions())?;
    }

    file.write_all(contents)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;

    Ok(())
}

/// Makes the directory at `path`, and those above it that are missing, for
/// the user alone where the system has that: what rumbo keeps is what a
/// person said and chose.
pub fn private_dir(path: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();

    builder.recursive(true);

    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);

    builder.create(path)
}
