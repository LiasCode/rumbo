use std::env;

use serde_json::{Map, Value};

use crate::config::Config;
use crate::error::Error;
use crate::home::Home;
use crate::plugins::{self, Kind};

/// In a command, the rumbo executable: for a program that starts rumbo, as
/// a front end does for each other session it shows.
const SELF: &str = "{self}";

/// A program rumbo starts, as it is started: the one the user registered,
/// or the one a plugin brings with what the user chose for it over what it
/// comes with.
#[derive(Debug, Clone, Default)]
pub struct Program {
    pub command: Vec<String>,
    /// For a provider, the model a new session starts with. Empty when
    /// none is set.
    pub model: String,
    /// Its configuration, as an object, when it has one.
    pub config: Option<Value>,
}

pub fn provider(config: &Config, home: &Home, name: &str) -> Result<Program, Error> {
    let chosen = config.providers.get(name).map(|chosen| match chosen {
        Some(chosen) => (chosen.command.clone(), chosen.config.clone()),
        None => (None, None),
    });

    let mut program = started(config, home, Kind::Provider, name, chosen)?;

    program.model = config
        .providers
        .get(name)
        .and_then(|chosen| chosen.as_ref()?.model.clone())
        .map(|model| model.0)
        .unwrap_or_default();

    Ok(program)
}

/// The front end called `name`. The one rumbo comes with is there without
/// being registered, unless one is registered with a command under its
/// name, which takes its place.
pub fn frontend(config: &Config, home: &Home, name: &str) -> Result<Frontend, Error> {
    let chosen = config.frontends.get(name).map(|chosen| match chosen {
        Some(chosen) => (chosen.command.clone(), chosen.config.clone()),
        None => (None, None),
    });

    let replaced = matches!(&chosen, Some((Some(command), _)) if !command.is_empty());

    if name == PLAIN && !replaced {
        let set = chosen.and_then(|(_, set)| set);

        return Ok(Frontend::Plain {
            config: set.map(Value::Object),
        });
    }

    started(config, home, Kind::Frontend, name, chosen).map(Frontend::Program)
}

/// The front end rumbo comes with, which a start uses when no other is
/// chosen.
pub const PLAIN: &str = "plain";

/// A front end rumbo is the host of.
#[derive(Debug, Clone)]
pub enum Frontend {
    /// The one rumbo comes with, which is part of this program.
    Plain {
        /// What the user chose for it.
        config: Option<Value>,
    },
    /// One that is a program of its own.
    Program(Program),
}

/// What the file holds of a program: its command and its configuration,
/// each when it is there. `None` is a program the file does not name.
type Chosen = Option<(Option<Vec<String>>, Option<Map<String, Value>>)>;

fn started(
    config: &Config,
    home: &Home,
    kind: Kind,
    name: &str,
    chosen: Chosen,
) -> Result<Program, Error> {
    let (called, section) = match kind {
        Kind::Provider => ("provider", "providers"),
        Kind::Frontend => ("front end", "frontends"),
    };

    let registered = chosen.is_some();
    let (command, set) = chosen.unwrap_or_default();

    // One registered under the name of one a plugin brings takes its place.
    if let Some(command) = command.filter(|command| !command.is_empty()) {
        return Ok(Program {
            command: resolved(command)?,
            config: set.map(Value::Object),
            ..Program::default()
        });
    }

    let Some(brought) = plugins::brought(config, home, kind, name)? else {
        let file = home.config.display();

        return Err(Error::said(if registered {
            format!("the {called} {name:?} has no command in {file}")
        } else {
            format!(
                "the {called} {name:?} is not registered: {file} has no {section}.{name}, \
                 and no plugin brings it"
            )
        }));
    };

    // What the user chose goes over what the plugin gives, field by field.
    let mut fields = brought.config.unwrap_or_default();

    fields.extend(set.unwrap_or_default());

    Ok(Program {
        command: resolved(brought.command)?,
        config: Some(Value::Object(fields)).filter(|fields| fields != &Value::Object(Map::new())),
        ..Program::default()
    })
}

/// A command with the rumbo executable where it names it.
fn resolved(mut command: Vec<String>) -> Result<Vec<String>, Error> {
    if !command.iter().any(|word| word == SELF) {
        return Ok(command);
    }

    let executable = env::current_exe()?.display().to_string();

    for word in &mut command {
        if word == SELF {
            word.clone_from(&executable);
        }
    }

    Ok(command)
}
