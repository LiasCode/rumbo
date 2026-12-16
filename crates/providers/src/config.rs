//! What a provider is given to work with: its configuration when it
//! starts, and the options of each request.

use rumbo_serve::Failure;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// Reads the configuration the host gives, where every field that is
/// missing has its default.
pub fn configuration<T: DeserializeOwned + Default>(given: Option<Value>) -> Result<T, Failure> {
    match given {
        None | Some(Value::Null) => Ok(T::default()),
        Some(given) => serde_json::from_value(given)
            .map_err(|error| Failure::new(format!("invalid config: {error}"))),
    }
}

/// The options these providers describe. One they do not is an error.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Options {
    effort: String,
}

/// The effort of a request: the one chosen for it, or else the one of the
/// configuration, when there is either. An empty one is none chosen, as a
/// front end may send for one run.
pub fn effort(options: Option<&Value>, configured: &str) -> Result<Option<String>, Failure> {
    let chosen = match options {
        None | Some(Value::Null) => Options::default(),
        Some(options) => Options::deserialize(options)
            .map_err(|error| Failure::new(format!("invalid options: {error}")))?,
    };

    Ok([chosen.effort.as_str(), configured]
        .into_iter()
        .find(|effort| !effort.is_empty())
        .map(String::from))
}
