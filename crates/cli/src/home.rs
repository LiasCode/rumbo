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
            data: named("RUMBO_DATA").map_or(dir, PathBuf::from),
        })
    }
}
