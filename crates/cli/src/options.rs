use rumbo_provider::Choice;
use serde_json::{Map, Value};

use crate::error::Error;

/// Lays what `-o` chose over the options a session already has, and
/// returns what it has from now on. Each is checked against what the
/// provider says it accepts, so that a misspelled one is not sent. An
/// empty value gives an option back to the provider's own.
pub fn chosen(
    provider: &str,
    offered: &[Choice],
    under: Option<Value>,
    changes: &[(String, String)],
) -> Result<Option<Value>, Error> {
    let mut options = match under {
        Some(Value::Object(options)) => options,
        _ => Map::new(),
    };

    for (name, written) in changes {
        let Some(option) = offered.iter().find(|option| &option.name == name) else {
            let names: Vec<&str> = offered.iter().map(|option| option.name.as_str()).collect();

            return Err(Error::said(if names.is_empty() {
                format!("{provider} has no option {name:?}: it has none")
            } else {
                format!(
                    "{provider} has no option {name:?}; it has: {}",
                    names.join(", ")
                )
            }));
        };

        if written.is_empty() {
            options.remove(name);
            continue;
        }

        options.insert(name.clone(), value(option, written)?);
    }

    Ok(Some(Value::Object(options)).filter(|options| options != &Value::Object(Map::new())))
}

/// Reads the value written for an option as what the provider says the
/// option is.
fn value(option: &Choice, written: &str) -> Result<Value, Error> {
    let name = &option.name;

    if !option.accepted.is_empty() && !option.accepted.iter().any(|accepted| accepted == written) {
        return Err(Error::said(format!(
            "the option {name} is one of: {}; got {written:?}",
            option.accepted.join(", ")
        )));
    }

    let read = serde_json::from_str::<Value>(written).ok();

    match (option.kind.as_str(), read) {
        ("number", Some(number @ Value::Number(_))) => Ok(number),
        ("number", _) => Err(Error::said(format!(
            "the option {name} is a number, got {written:?}"
        ))),

        ("boolean", Some(switch @ Value::Bool(_))) => Ok(switch),
        ("boolean", _) => Err(Error::said(format!(
            "the option {name} is true or false, got {written:?}"
        ))),

        ("string", _) => Ok(Value::String(written.to_string())),

        // An option of no kind takes what its value reads as: true and 3
        // are a boolean and a number, and anything else is text.
        (_, Some(read)) => Ok(read),
        (_, None) => Ok(Value::String(written.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn offered() -> Vec<Choice> {
        let option = |name: &str, kind: &str, accepted: &[&str]| Choice {
            name: name.to_string(),
            kind: kind.to_string(),
            accepted: accepted.iter().map(|value| value.to_string()).collect(),
            ..Choice::default()
        };

        vec![
            option("effort", "string", &["low", "high"]),
            option("budget", "number", &[]),
            option("thinking", "boolean", &[]),
            option("extra", "", &[]),
        ]
    }

    fn choose(under: Option<Value>, changes: &[(&str, &str)]) -> Result<Option<Value>, String> {
        let changes: Vec<(String, String)> = changes
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();

        chosen("canned", &offered(), under, &changes).map_err(|error| error.to_string())
    }

    #[test]
    fn what_is_chosen_goes_over_what_the_session_has() {
        let options = choose(
            Some(json!({"effort": "low", "budget": 3})),
            &[
                ("effort", "high"),
                ("thinking", "true"),
                ("extra", "7"),
                ("budget", ""),
            ],
        );

        assert_eq!(
            options,
            Ok(Some(
                json!({"effort": "high", "thinking": true, "extra": 7})
            ))
        );

        // Giving back the last one leaves no options at all.
        assert_eq!(
            choose(Some(json!({"budget": 3})), &[("budget", "")]),
            Ok(None)
        );
    }

    #[test]
    fn what_the_provider_does_not_accept_is_refused() {
        assert_eq!(
            choose(None, &[("effrot", "high")]).unwrap_err(),
            "canned has no option \"effrot\"; it has: effort, budget, thinking, extra"
        );

        assert_eq!(
            choose(None, &[("effort", "medium")]).unwrap_err(),
            "the option effort is one of: low, high; got \"medium\""
        );

        assert!(choose(None, &[("budget", "many")]).is_err());
        assert!(choose(None, &[("thinking", "1")]).is_err());
    }
}
