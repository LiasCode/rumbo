//! Where the programs rumbo comes with keep what they need to reach a
//! server, such as the API key a person gave one. It is theirs: each keeps
//! a file that only the user can read, and the host never sees it.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Why credentials could not be read or kept. It never says what they are.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the credentials in {} cannot be read: {why}", path.display())]
    Broken { path: PathBuf, why: String },
    #[error("the credentials in {}: {error}", path.display())]
    Io { path: PathBuf, error: io::Error },
}

/// The file of one program, which holds its credentials for each server it
/// reaches, by the server's address. It is the one the rumbo written in Go
/// keeps.
#[derive(Debug, Clone)]
pub struct Store {
    path: PathBuf,
}

/// What is kept for one server.
#[derive(Default, Serialize, Deserialize)]
struct Server {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    api_key: String,
    /// What else is there, which is kept as it is.
    #[serde(flatten)]
    rest: Map<String, Value>,
}

type Servers = BTreeMap<String, Server>;

impl Store {
    /// The store of the program called `name`, in the directory `dir`.
    pub fn new(dir: &Path, name: &str) -> Self {
        Self {
            path: dir.join(format!("{name}.json")),
        }
    }

    /// The file, for a person to know where it is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The API key kept for `server`, when there is one.
    pub fn api_key(&self, server: &str) -> Result<Option<String>, Error> {
        let kept = self.read()?.remove(server).unwrap_or_default();

        Ok(Some(kept.api_key).filter(|key| !key.is_empty()))
    }

    /// Keeps `key` for `server`, and leaves the other servers as they are.
    pub fn set_api_key(&self, server: &str, key: &str) -> Result<(), Error> {
        self.change(|servers| {
            servers.entry(server.to_string()).or_default().api_key = key.to_string();

            true
        })?;

        Ok(())
    }

    /// Forgets the API key kept for `server`, and returns whether there was
    /// one.
    pub fn remove_api_key(&self, server: &str) -> Result<bool, Error> {
        self.change(|servers| match servers.get_mut(server) {
            Some(kept) if !kept.api_key.is_empty() => {
                kept.api_key.clear();

                true
            }
            _ => false,
        })
    }

    /// Makes a change of what is kept, unless it returns that there is
    /// none to make, and returns the same.
    fn change(&self, change: impl FnOnce(&mut Servers) -> bool) -> Result<bool, Error> {
        let _held = self.hold().map_err(|error| self.failed(error))?;
        let mut servers = self.read()?;

        if !change(&mut servers) {
            return Ok(false);
        }

        let mut written =
            serde_json::to_vec_pretty(&servers).map_err(|error| self.failed(error.into()))?;

        written.push(b'\n');

        rumbo_files::replace(&self.path, &written).map_err(|error| self.failed(error))?;

        Ok(true)
    }

    /// Waits until no other process changes the file, and has it until what
    /// it returns is dropped. The rumbo written in Go waits on the same
    /// lock.
    fn hold(&self) -> io::Result<File> {
        if let Some(dir) = self.path.parent() {
            rumbo_files::private_dir(dir)?;
        }

        let held = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.path.with_extension("json.lock"))?;

        held.lock()?;

        Ok(held)
    }

    fn read(&self) -> Result<Servers, Error> {
        let written = match fs::read(&self.path) {
            Ok(written) => written,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Servers::new()),
            Err(error) => return Err(self.failed(error)),
        };

        serde_json::from_slice(&written).map_err(|error| Error::Broken {
            path: self.path.clone(),
            // Where it is wrong, and not what is there: the error of serde
            // can quote it.
            why: format!("line {}, column {}", error.line(), error.column()),
        })
    }

    fn failed(&self, error: io::Error) -> Error {
        Error::Io {
            path: self.path.clone(),
            error,
        }
    }
}
