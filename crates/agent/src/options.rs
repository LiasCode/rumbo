//! The options of a provider: how a person chooses one, and how the values
//! chosen in different places come to the ones a request takes. The command
//! line and the functions of the host both go through it, so a choice is
//! written and checked the same way wherever it is made.

use rumbo_provider::{Choice, Description};
use serde_json::{Map, Value};

use crate::configuration::CONFIG_FILE;

/// What a person's changes left chosen.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Left {
    /// The values chosen, as an object, when there are any.
    pub options: Option<Value>,
    /// Each change in words, for the person.
    pub said: Vec<String>,
}

/// Lays `changes`, each a name and the value written for it, over the
/// options a session already has. Each is checked against what the provider
/// says it accepts, so that a misspelled one is not sent. An empty value
/// gives an option back to the provider's own.
pub fn choose(
    provider: &str,
    offered: &[Choice],
    under: Option<&Value>,
    changes: &[(String, String)],
) -> Result<Left, String> {
    let mut options = match under {
        Some(Value::Object(options)) => options.clone(),
        _ => Map::new(),
    };

    let mut said = Vec::new();

    for (name, written) in changes {
        // One the provider does not offer any more can still be given back.
        if written.is_empty() {
            if options.remove(name).is_none() {
                return Err(format!(
                    "the option {name} is not chosen in the session, so there is nothing to give back"
                ));
            }

            said.push(format!("{name}: given back to {provider}'s"));

            continue;
        }

        let Some(option) = offered.iter().find(|option| &option.name == name) else {
            let names: Vec<&str> = offered.iter().map(|option| option.name.as_str()).collect();

            return Err(if names.is_empty() {
                format!("{provider} has no option {name:?}: it has none")
            } else {
                format!(
                    "{provider} has no option {name:?}; it has: {}",
                    names.join(", ")
                )
            });
        };

        let value = value(option, written)?;

        said.push(format!("{name} = {}", plain(&value)));
        options.insert(name.clone(), value);
    }

    Ok(Left {
        options: object(options),
        said,
    })
}

/// Reads the names of several things as a person writes them, separated by
/// commas, each once.
pub fn names(written: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();

    for name in written.split(',').map(str::trim) {
        if !name.is_empty() && names.iter().all(|known| known != name) {
            names.push(name.to_string());
        }
    }

    names
}

/// Reads changes as a person writes them, each name once.
pub fn changes(written: &[String]) -> Result<Vec<(&str, &str)>, String> {
    let mut changes: Vec<(&str, &str)> = Vec::new();

    for each in written {
        let (name, value) = change(each)?;

        if changes.iter().any(|(known, _)| *known == name) {
            return Err(format!("{name} is given twice"));
        }

        changes.push((name, value));
    }

    Ok(changes)
}

/// Reads a change as a person writes it, `name=value`, where an empty value
/// gives the name back to what is under it.
pub(crate) fn change(written: &str) -> Result<(&str, &str), String> {
    written
        .split_once('=')
        .filter(|(name, _)| !name.is_empty())
        .ok_or_else(|| format!("a change is name=value, such as effort=high, got {written:?}"))
}

/// Reads the value written for the setting `name` of a program that does
/// not describe it: true and 3 are a boolean and a number, and anything
/// else is text.
pub fn undescribed(name: &str, written: &str) -> Result<Value, String> {
    let any = Choice {
        name: name.to_string(),
        ..Choice::default()
    };

    value(&any, written)
}

/// Reads the value written for an option as what the provider says the
/// option is.
pub(crate) fn value(option: &Choice, written: &str) -> Result<Value, String> {
    let name = &option.name;

    if !option.accepted.is_empty() && !option.accepted.iter().any(|accepted| accepted == written) {
        return Err(format!(
            "{name} is one of: {}; got {written:?}",
            option.accepted.join(", ")
        ));
    }

    let read = serde_json::from_str::<Value>(written).ok();

    match (option.kind.as_str(), read) {
        ("number", Some(number @ Value::Number(_))) => Ok(number),
        ("number", _) => Err(format!("{name} is a number, got {written:?}")),

        ("boolean", Some(switch @ Value::Bool(_))) => Ok(switch),
        ("boolean", _) => Err(format!("{name} is true or false, got {written:?}")),

        ("string", _) => Ok(Value::String(written.to_string())),

        // An option of no kind takes what its value reads as: true and 3
        // are a boolean and a number, and anything else is text.
        (_, Some(read)) => Ok(read),
        (_, None) => Ok(Value::String(written.to_string())),
    }
}

/// A value as a person writes it: text without its quotes, and anything
/// else as JSON has it.
pub(crate) fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// A value as a person reads it: text without its quotes, unless there is
/// none.
pub fn shown(value: &Value) -> String {
    match value {
        Value::String(text) if text.is_empty() => value.to_string(),
        _ => plain(value),
    }
}

/// Reads the configuration of a program as a person writes it, a JSON
/// object. One with nothing in it is none.
pub fn configuration(written: &str) -> Result<Option<Value>, String> {
    serde_json::from_str(written)
        .map(object)
        .map_err(|error| format!("its configuration is not a JSON object: {error}"))
}

/// Why a setting of a program that is not in the file cannot be given back,
/// where `config` is what the program is started with.
pub fn nothing_to_give_back(
    program: &str,
    name: &str,
    config: Option<&Value>,
    origin: Option<&str>,
) -> String {
    let mut said = format!(
        "{name} is not set for {program} in {CONFIG_FILE}, so there is nothing to give back"
    );

    if let (Some(value), Some(origin)) = (config.and_then(|config| config.get(name)), origin) {
        said.push_str(&format!(
            "; {} is how the {origin} brings it, and setting it changes that",
            shown(value)
        ));
    }

    said
}

/// The fields of a provider's configuration that the provider describes as
/// options, which are the values its requests take when nothing else is
/// chosen.
pub(crate) fn configured(config: Option<&Value>, offers: &Description) -> Option<Value> {
    let fields = config?.as_object()?;

    object(
        offers
            .options
            .iter()
            .filter_map(|option| Some((option.name.clone(), fields.get(&option.name)?.clone())))
            .collect(),
    )
}

/// The values of `under` with those of `over` in their place, where both
/// are objects; otherwise whichever there is, `over` first.
pub(crate) fn over(under: Option<&Value>, over: Option<&Value>) -> Option<Value> {
    match (under, over) {
        (Some(Value::Object(under)), Some(Value::Object(over))) => {
            let mut values = under.clone();

            values.extend(over.clone());

            Some(Value::Object(values))
        }

        (under, over) => over.or(under).cloned(),
    }
}

/// An object with `fields`, or nothing when there are none.
fn object(fields: Map<String, Value>) -> Option<Value> {
    if fields.is_empty() {
        return None;
    }

    Some(Value::Object(fields))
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

    fn left(under: Option<Value>, changes: &[(&str, &str)]) -> Result<Left, String> {
        let changes: Vec<(String, String)> = changes
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();

        choose("canned", &offered(), under.as_ref(), &changes)
    }

    #[test]
    fn what_is_chosen_goes_over_what_the_session_has() {
        let changed = left(
            Some(json!({"effort": "low", "budget": 3})),
            &[
                ("effort", "high"),
                ("thinking", "true"),
                ("extra", "7"),
                ("budget", ""),
            ],
        )
        .unwrap();

        assert_eq!(
            changed.options,
            Some(json!({"effort": "high", "thinking": true, "extra": 7}))
        );

        assert_eq!(
            changed.said,
            [
                "effort = high",
                "thinking = true",
                "extra = 7",
                "budget: given back to canned's"
            ]
        );

        // Giving back the last one leaves no options at all, and one the
        // provider does not offer any more can be given back, too.
        for name in ["budget", "retired"] {
            let changed = left(Some(json!({name: 3})), &[(name, "")]).unwrap();

            assert_eq!(changed.options, None);
        }
    }

    #[test]
    fn what_the_provider_does_not_accept_is_refused() {
        assert_eq!(
            left(None, &[("effrot", "high")]).unwrap_err(),
            "canned has no option \"effrot\"; it has: effort, budget, thinking, extra"
        );

        assert_eq!(
            left(None, &[("effort", "medium")]).unwrap_err(),
            "effort is one of: low, high; got \"medium\""
        );

        assert_eq!(
            left(None, &[("effort", "")]).unwrap_err(),
            "the option effort is not chosen in the session, so there is nothing to give back"
        );

        assert!(left(None, &[("budget", "many")]).is_err());
        assert!(left(None, &[("thinking", "1")]).is_err());
    }
}
