use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use tempfile::TempDir;

use crate::tool::ToolError;

/// What the tools share.
#[derive(Default)]
pub(crate) struct State {
    pub seen: Seen,
    pub jobs: Jobs,
    pub saved: Saved,
}

impl State {
    pub fn close(&self) {
        self.jobs.stop_all();
        self.saved.remove();
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.close();
    }
}

/// Locks what a thread that panicked may have left locked: nothing here is
/// left half changed by a panic.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Remembers the state of each file as the model last saw it, so a file is
/// not replaced whole by a model that does not know what is in it.
#[derive(Default)]
pub(crate) struct Seen {
    stamps: Mutex<HashMap<PathBuf, Stamp>>,
}

#[derive(PartialEq)]
struct Stamp {
    size: u64,
    modified: Option<SystemTime>,
}

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;

        Some(Self {
            size: metadata.len(),
            modified: metadata.modified().ok(),
        })
    }
}

impl Seen {
    /// Notes that the model knows the current content of `path`.
    pub fn record(&self, path: &Path) {
        if let Some(stamp) = Stamp::of(path) {
            lock(&self.stamps).insert(path.to_path_buf(), stamp);
        }
    }

    /// Fails when `path`, which the model calls `name`, must not be replaced
    /// whole: it exists and the model has not read it, or it changed since
    /// the model did.
    pub fn overwritable(&self, path: &Path, name: &str) -> Result<(), ToolError> {
        let Some(current) = Stamp::of(path) else {
            return Ok(());
        };

        match lock(&self.stamps).get(path) {
            None => Err(ToolError::new(format!(
                "{name} already exists and you have not read it. Read it first, or change it with edit"
            ))),

            Some(known) if *known != current => Err(ToolError::new(format!(
                "{name} changed since you last read it. Read it again before replacing it"
            ))),

            Some(_) => Ok(()),
        }
    }
}

/// The process groups started in the background, each by the system's id of
/// the process that leads it. One that ended is still among them.
#[derive(Default)]
pub(crate) struct Jobs {
    groups: Mutex<Vec<u32>>,
}

impl Jobs {
    pub fn add(&self, group: u32) {
        lock(&self.groups).push(group);
    }

    pub fn groups(&self) -> Vec<u32> {
        lock(&self.groups).clone()
    }

    pub fn stop_all(&self) {
        // A group that already ended is not there to stop, which is fine.
        for group in lock(&self.groups).drain(..) {
            rumbo_procgroup::kill(group);
        }
    }
}

/// The directory where the tools keep what they save for the model: the
/// whole of a long output, and what a background process writes. It is made
/// when first needed and removed with the tools, so nothing is left in the
/// system's temporary directory.
#[derive(Default)]
pub(crate) struct Saved {
    dir: Mutex<Option<TempDir>>,
}

impl Saved {
    /// Makes a new file whose name starts with `prefix` and ends with
    /// `suffix`.
    pub fn create(&self, prefix: &str, suffix: &str) -> std::io::Result<(File, PathBuf)> {
        let mut dir = lock(&self.dir);

        if dir.is_none() {
            *dir = Some(tempfile::Builder::new().prefix("rumbo-").tempdir()?);
        }

        let Some(dir) = dir.as_ref() else {
            unreachable!("the directory was made above");
        };

        let file = tempfile::Builder::new()
            .prefix(prefix)
            .suffix(suffix)
            .tempfile_in(dir.path())?;

        file.keep().map_err(|error| error.error)
    }

    /// Deletes the directory and everything in it.
    pub fn remove(&self) {
        lock(&self.dir).take();
    }
}
