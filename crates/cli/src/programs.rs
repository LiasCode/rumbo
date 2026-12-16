use std::collections::BTreeSet;
use std::env;
use std::io::{self, IsTerminal};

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
    /// For an extension, the tools of rumbo's it takes the place of.
    pub replaces: Vec<String>,
    /// The plugin that brings it, unless the user registered it.
    pub plugin: Option<String>,
}

/// The names of the programs of a kind there are: those the plugins bring,
/// those the file names, and the front ends rumbo comes with.
pub fn names(config: &Config, home: &Home, kind: Kind) -> Result<BTreeSet<String>, Error> {
    let mut names = plugins::names(config, home, kind)?;

    match kind {
        Kind::Provider => names.extend(config.providers.keys().cloned()),
        Kind::Extension => names.extend(config.extensions.keys().cloned()),

        Kind::Frontend => {
            names.extend(config.frontends.keys().cloned());
            names.extend(BuiltIn::ALL.map(|built_in| built_in.name().to_string()));
        }
    }

    Ok(names)
}

/// The program of a kind called `name`, of which a front end rumbo comes
/// with has no command.
pub fn program(config: &Config, home: &Home, kind: Kind, name: &str) -> Result<Program, Error> {
    match kind {
        Kind::Provider => provider(config, home, name),
        Kind::Extension => extension(config, home, name),

        Kind::Frontend => Ok(match frontend(config, home, name)? {
            Frontend::Program(program) => program,
            Frontend::BuiltIn { config, .. } => Program {
                config,
                ..Program::default()
            },
        }),
    }
}

/// The fields of the configuration of a program the user set.
pub fn own<'a>(config: &'a Config, kind: Kind, name: &str) -> Option<&'a Map<String, Value>> {
    match kind {
        Kind::Provider => config.providers.get(name)?.as_ref()?.config.as_ref(),
        Kind::Frontend => config.frontends.get(name)?.as_ref()?.config.as_ref(),
        Kind::Extension => config.extensions.get(name)?.as_ref()?.config.as_ref(),
    }
}

/// Whether the user registered a program of a kind as `name`, with a command
/// of its own.
pub fn is_registered(config: &Config, kind: Kind, name: &str) -> bool {
    let command = match kind {
        Kind::Provider => config
            .providers
            .get(name)
            .and_then(|chosen| chosen.as_ref()?.command.as_ref()),
        Kind::Frontend => config
            .frontends
            .get(name)
            .and_then(|chosen| chosen.as_ref()?.command.as_ref()),
        Kind::Extension => config
            .extensions
            .get(name)
            .and_then(|chosen| chosen.as_ref()?.command.as_ref()),
    };

    command.is_some_and(|command| !command.is_empty())
}

/// Whether the file has the program of a kind called `name`: one the user
/// registered, or what they chose for one that is there anyway.
pub fn in_file(config: &Config, kind: Kind, name: &str) -> bool {
    match kind {
        Kind::Provider => config.providers.contains_key(name),
        Kind::Frontend => config.frontends.contains_key(name),
        Kind::Extension => config.extensions.contains_key(name),
    }
}

/// What brings the program of a kind called `name`, in words, also when the
/// user registered one in its place: a plugin, or rumbo itself.
pub fn bringer(
    config: &Config,
    home: &Home,
    kind: Kind,
    name: &str,
) -> Result<Option<String>, Error> {
    if kind == Kind::Frontend && BuiltIn::named(name).is_some() {
        return Ok(Some("rumbo".to_string()));
    }

    let brought = plugins::brought(config, home, kind, name)?;

    Ok(brought.map(|(plugin, _)| format!("the plugin {plugin}")))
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

pub fn extension(config: &Config, home: &Home, name: &str) -> Result<Program, Error> {
    let chosen = config.extensions.get(name).map(|chosen| match chosen {
        Some(chosen) => (chosen.command.clone(), chosen.config.clone()),
        None => (None, None),
    });

    let mut program = started(config, home, Kind::Extension, name, chosen)?;

    // What the user has it replace goes over what a plugin does.
    if let Some(replaces) = replaced(config, name) {
        program.replaces = replaces.to_vec();
    }

    Ok(program)
}

/// The tools of rumbo's the user has the extension `name` take the place
/// of, when they said any.
pub fn replaced<'a>(config: &'a Config, name: &str) -> Option<&'a [String]> {
    let replaces = config.extensions.get(name)?.as_ref()?.replaces.as_deref()?;

    (!replaces.is_empty()).then_some(replaces)
}

/// The front end called `name`. Those rumbo comes with are there without
/// being registered, unless one is registered with a command under the name
/// of one, which takes its place.
pub fn frontend(config: &Config, home: &Home, name: &str) -> Result<Frontend, Error> {
    let chosen = config.frontends.get(name).map(|chosen| match chosen {
        Some(chosen) => (chosen.command.clone(), chosen.config.clone()),
        None => (None, None),
    });

    let replaced = matches!(&chosen, Some((Some(command), _)) if !command.is_empty());

    if let Some(which) = BuiltIn::named(name).filter(|_| !replaced) {
        let set = chosen.and_then(|(_, set)| set);

        return Ok(Frontend::BuiltIn {
            which,
            config: set.map(Value::Object),
        });
    }

    started(config, home, Kind::Frontend, name, chosen).map(Frontend::Program)
}

/// A front end rumbo comes with, which is part of this program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltIn {
    /// For pipes and scripts.
    Plain,
    /// For a person at a terminal.
    Tui,
}

impl BuiltIn {
    pub const ALL: [Self; 2] = [Self::Plain, Self::Tui];

    pub fn name(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Tui => "tui",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|each| each.name() == name)
    }

    /// The one a start uses when no front end is chosen: the one for a
    /// person when there is one, who reads and writes at the terminal.
    pub fn fitting() -> Self {
        match io::stdin().is_terminal() && io::stdout().is_terminal() {
            true => Self::Tui,
            false => Self::Plain,
        }
    }
}

/// A front end rumbo is the host of.
#[derive(Debug, Clone)]
pub enum Frontend {
    /// One rumbo comes with.
    BuiltIn {
        which: BuiltIn,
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
    let (called, section) = (kind.called(), kind.section());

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

    let Some((plugin, brought)) = plugins::brought(config, home, kind, name)? else {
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
        replaces: brought.replaces.unwrap_or_default(),
        plugin: Some(plugin),
        ..Program::default()
    })
}

/// A command with the rumbo executable where it names it.
pub fn resolved(mut command: Vec<String>) -> Result<Vec<String>, Error> {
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
