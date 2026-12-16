//! The program's end of the Agent Provider Protocol (`docs/protocol.md`)
//! and of the Agent Extension Protocol (`docs/extension-protocol.md`), for
//! the providers and the extensions rumbo comes with. It reads the host's
//! requests, runs each beside the others so that one can be cancelled, and
//! writes what they answer. What a program does with a request is its own.
//!
//! It knows nothing of the layers a host is made of: a program anybody
//! writes knows as much. Of each protocol it has what those programs use.

mod extension;
mod failure;
mod provider;
mod server;
pub mod wire;

use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde_json::Value;

pub use extension::{Extension, Given, extend};
pub use failure::Failure;
pub use provider::{Hello, Provider, serve};
pub use server::Caller;

/// Gives the variables of the environment, which a program does not read by
/// itself.
pub type Environment = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Reads the configuration the host gives, where every field that is
/// missing has its default.
pub fn configuration<T: DeserializeOwned + Default>(given: Option<Value>) -> Result<T, Failure> {
    match given {
        None | Some(Value::Null) => Ok(T::default()),
        Some(given) => serde_json::from_value(given)
            .map_err(|error| Failure::new(format!("invalid config: {error}"))),
    }
}
