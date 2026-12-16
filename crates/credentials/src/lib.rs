//! Where the programs rumbo comes with keep what they need to reach a
//! server: the API key a person gave one, or what signing in to it gave. It
//! is theirs: each keeps a file that only the user can read, and the host
//! never sees it.

use std::collections::BTreeMap;
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    host_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grant: Option<Grant>,
    /// What else is there, which is kept as it is.
    #[serde(flatten)]
    rest: Map<String, Value>,
}

type Servers = BTreeMap<String, Server>;

/// This installation as a server knows it. Signing out keeps it, so signing
/// in again is not a new one. Each is empty while it is not known.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Registration {
    /// The client the server issued.
    pub client_id: String,
    /// What this installation calls itself to the server.
    pub host_id: String,
}

/// What signing in to a server gave: the tokens for one account, which are
/// renewed as they expire, and who that account is. It has no `Debug`, so
/// that nothing prints it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    #[serde(default)]
    pub subject: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub email: String,
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    /// When the access token expires, when the server says.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "or_unknown"
    )]
    pub expires_at: Option<DateTime<Utc>>,
    /// The earliest the server takes a renewal, when it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_after: Option<DateTime<Utc>>,
    /// The rumbo written in Go writes none as null.
    #[serde(default, deserialize_with = "or_none")]
    pub scopes: Vec<String>,
    /// The last proof of who the account is.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id_token: String,
}

fn or_none<'de, D: Deserializer<'de>>(given: D) -> Result<Vec<String>, D::Error> {
    Ok(Option::deserialize(given)?.unwrap_or_default())
}

/// The rumbo written in Go writes a time that is not known as the first of
/// the year 1.
fn or_unknown<'de, D: Deserializer<'de>>(given: D) -> Result<Option<DateTime<Utc>>, D::Error> {
    let given: Option<DateTime<Utc>> = Option::deserialize(given)?;

    Ok(given.filter(|at| at.timestamp() > 0))
}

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

    /// This installation as `server` knows it.
    pub fn registration(&self, server: &str) -> Result<Registration, Error> {
        let kept = self.read()?.remove(server).unwrap_or_default();

        Ok(Registration {
            client_id: kept.client_id,
            host_id: kept.host_id,
        })
    }

    /// What signing in to `server` gave, when somebody is signed in.
    pub fn grant(&self, server: &str) -> Result<Option<Grant>, Error> {
        Ok(self.read()?.remove(server).and_then(|kept| kept.grant))
    }

    /// Waits until no other process changes the file, and has it until what
    /// it returns is dropped. The rumbo written in Go waits on the same
    /// lock.
    pub fn hold(&self) -> Result<Held<'_>, Error> {
        let file = self.lock_file().map_err(|error| self.failed(error))?;

        file.lock().map_err(|error| self.failed(error))?;

        Ok(Held {
            store: self,
            _file: file,
        })
    }

    /// The same as [`Store::hold`], without waiting: nothing while another
    /// has it. It is for who does something else meanwhile.
    pub fn try_hold(&self) -> Result<Option<Held<'_>>, Error> {
        let file = self.lock_file().map_err(|error| self.failed(error))?;

        match file.try_lock() {
            Ok(()) => Ok(Some(Held {
                store: self,
                _file: file,
            })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(self.failed(error)),
        }
    }

    fn lock_file(&self) -> io::Result<File> {
        if let Some(dir) = self.path.parent() {
            rumbo_files::private_dir(dir)?;
        }

        File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.path.with_extension("json.lock"))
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

/// The file while this process has it for itself, which is when it can be
/// changed. The other servers are left as they are.
pub struct Held<'a> {
    store: &'a Store,
    /// The lock goes when the file is closed.
    _file: File,
}

impl Held<'_> {
    pub fn set_api_key(&self, server: &str, key: &str) -> Result<(), Error> {
        self.change(server, |kept| kept.api_key = key.to_string())
    }

    /// Forgets the API key kept for `server`, and returns whether there was
    /// one.
    pub fn remove_api_key(&self, server: &str) -> Result<bool, Error> {
        if self.store.api_key(server)?.is_none() {
            return Ok(false);
        }

        self.change(server, |kept| kept.api_key.clear())?;

        Ok(true)
    }

    pub fn set_registration(&self, server: &str, as_known: &Registration) -> Result<(), Error> {
        self.change(server, |kept| {
            kept.client_id.clone_from(&as_known.client_id);
            kept.host_id.clone_from(&as_known.host_id);
        })
    }

    /// Keeps what signing in to `server` gave, or forgets it.
    pub fn set_grant(&self, server: &str, grant: Option<Grant>) -> Result<(), Error> {
        self.change(server, |kept| kept.grant = grant)
    }

    fn change(&self, server: &str, change: impl FnOnce(&mut Server)) -> Result<(), Error> {
        let store = self.store;
        let mut servers = store.read()?;

        change(servers.entry(server.to_string()).or_default());

        let mut written =
            serde_json::to_vec_pretty(&servers).map_err(|error| store.failed(error.into()))?;

        written.push(b'\n');

        rumbo_files::replace(&store.path, &written).map_err(|error| store.failed(error))
    }
}
