//! What is set for a front end. Unlike a provider and an extension, one
//! needs the terminal to start, so a change of it is not tried: the front
//! end checks what it is given when it starts.

use rumbo_agent::{CONFIG_FILE, options};
use serde_json::Value;

use crate::chosen::{self, CONFIG, Chosen, registered, registrable};
use crate::edit::{self, Edit};
use crate::error::Error;
use crate::plugins::Kind;
use crate::programs::{self, Bringer};

const KIND: Kind = Kind::Frontend;

/// When a change of a front end takes effect.
const APPLIES: &str =
    "it applies from the next start of rumbo, which is when the front end checks it";

/// Says how a front end is started and what is set for it.
pub fn show(chosen: &Chosen, name: &str) -> Result<String, Error> {
    let config = chosen.read().map_err(Error::Said)?;
    let program = programs::program(&config, &chosen.home, KIND, name)?;

    let set = match &program.config {
        Some(config) => config.to_string(),
        None => "(not set)".to_string(),
    };

    Ok(format!(
        "{name}: {}\nconfiguration: {set}",
        chosen::started(&program)
    ))
}

/// Changes fields of a front end's configuration, each change written
/// `name=value`, where an empty value gives one back to its default.
pub fn set(chosen: &Chosen, name: &str, written: &[String]) -> Result<String, Error> {
    let changes = options::changes(written).map_err(Error::Said)?;
    let mut said = Vec::new();

    edit::change(&chosen.home.config, |config| {
        let program = programs::program(config, &chosen.home, KIND, name)?;
        let own = programs::own(config, KIND, name);
        let mut edits = Vec::new();

        for (field, written) in changes {
            let value = match written {
                "" if own.is_none_or(|own| !own.contains_key(field)) => {
                    let origin = program.bringer.as_ref().map(Bringer::origin);

                    return Err(Error::Said(options::nothing_to_give_back(
                        name,
                        field,
                        program.config.as_ref(),
                        origin.as_deref(),
                    )));
                }

                "" => None,
                written => Some(options::undescribed(field, written).map_err(Error::Said)?),
            };

            said.push(match &value {
                Some(value) => format!("{field} = {}", options::shown(value)),
                None => format!("{field}: given back to its default"),
            });

            edits.push(chosen::kept(
                &[KIND.section(), name],
                &[CONFIG, field],
                value,
            ));
        }

        Ok(edits)
    })?;

    Ok(format!(
        "{}\nkept in {CONFIG_FILE}; {APPLIES}",
        said.join("\n")
    ))
}

/// Registers a front end. Its configuration is an object.
pub fn add(
    chosen: &Chosen,
    name: &str,
    command: &[String],
    set: Option<&Value>,
) -> Result<String, Error> {
    edit::change(&chosen.home.config, |config| {
        registrable(config, KIND, name)?;

        Ok(vec![Edit::put(
            &[KIND.section(), name],
            registered(command, &[], set),
        )])
    })?;

    Ok(format!(
        "registered the front end {name}, which was not started; rumbo -f {name} starts it, and \
         rumbo system set frontend={name} has every start use it"
    ))
}
