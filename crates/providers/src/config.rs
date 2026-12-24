//! The options of a request these providers have, and how a person is told
//! what a model takes.

use rumbo_serve::Failure;
use rumbo_serve::wire::Choice;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// The options of a request: those `chosen` for it, over the `configured`
/// ones. One that is not among the `described` is an error. An empty one is
/// none chosen, as a front end may send for one run.
pub fn options<T>(
    configured: &T,
    chosen: Option<&Value>,
    described: &[Choice],
) -> Result<T, Failure>
where
    T: Serialize + DeserializeOwned,
{
    let invalid = |why: String| Failure::new(format!("invalid options: {why}"));

    let chosen = match chosen {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(chosen)) => chosen.clone(),
        Some(other) => return Err(invalid(format!("{other} is not an object"))),
    };

    if let Some(name) = chosen
        .keys()
        .find(|name| described.iter().all(|choice| choice.name != name.as_str()))
    {
        return Err(invalid(format!("there is no option {name:?}")));
    }

    let mut options =
        serde_json::to_value(configured).map_err(|error| invalid(error.to_string()))?;

    for (name, value) in chosen {
        if !value.is_null() && value != "" {
            options[name] = value;
        }
    }

    T::deserialize(options).map_err(|error| invalid(error.to_string()))
}

/// Whether a number that is 0 when none is chosen was not.
pub fn is_zero(number: &u32) -> bool {
    *number == 0
}

/// A count of tokens as a person says it, such as 272k or 1M.
pub fn tokens(count: u64) -> String {
    match count {
        1_000_000.. if count.is_multiple_of(100_000) => {
            format!("{}M", count as f64 / 1_000_000.0)
        }
        1_000.. => format!("{}k", count / 1_000),
        _ => count.to_string(),
    }
}
