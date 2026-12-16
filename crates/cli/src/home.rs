use std::env;
use std::path::PathBuf;

use crate::error::Error;

/// Where rumbo keeps what is its own. It is one directory, the same on
/// every system: `RUMBO_HOME`, or `.rumbo` in the user's home directory.
/// This is the only place that reads the environment to find it.
#[derive(Debug, Clone)]
pub struct Home {
    /// The file that holds what the user chose: `RUMBO_CONFIG`, or
    /// `config.yaml` in rumbo's directory.
    pub config: PathBuf,
    /// The directory the sessions and the plugins are kept under:
    /// `RUMBO_DATA`, or rumbo's directory.
    pub data: PathBuf,
    /// The directory the keys the user gave the providers are kept in, which
    /// is always in rumbo's directory: they are the user's, and no data.
    pub credentials: PathBuf,
    /// The directory of the user's own guide and skills, which every
    /// session is told of: `RUMBO_AMBIENT_DIR`, or rumbo's directory.
    pub user: PathBuf,
}

impl Home {
    pub fn find() -> Result<Self, Error> {
        let named = |variable: &str| env::var_os(variable).filter(|value| !value.is_empty());

        let dir = match named("RUMBO_HOME") {
            Some(dir) => PathBuf::from(dir),
            None => env::home_dir()
                .ok_or_else(|| {
                    Error::said("the user's home directory is not known; set RUMBO_HOME")
                })?
                .join(".rumbo"),
        };

        Ok(Self {
            config: named("RUMBO_CONFIG").map_or_else(|| dir.join("config.yaml"), PathBuf::from),
            data: named("RUMBO_DATA").map_or_else(|| dir.clone(), PathBuf::from),
            credentials: dir.join("credentials"),
            user: named("RUMBO_AMBIENT_DIR").map_or(dir, PathBuf::from),
        })
    }
}
