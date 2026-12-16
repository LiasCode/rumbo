//! The commands that show and change what is chosen: rumbo's own settings,
//! and the providers, the front ends, and the extensions. What each does is
//! the same as the function of the host a front end offers for it, so they
//! check and say the same things.

use std::env;
use std::sync::Arc;

use rumbo_agent::{Configuration, Places, Setup, find_skills, options, table, written};
use rumbo_core::tools::Tools;
use serde_json::Value;

use crate::chosen::Chosen;
use crate::error::Error;
use crate::frontends;
use crate::home::Home;
use crate::output;
use crate::plugins::Kind;
use crate::system;

/// What is asked of what is chosen.
#[derive(Debug, PartialEq)]
pub enum Asked {
    /// The skills that apply in the directory rumbo is started in.
    Skills,
    /// Everything that is chosen, and what applies where nothing is.
    Config,
    /// The settings of rumbo itself.
    System,
    /// Change them, each change written `name=value`.
    SetSystem(Vec<String>),
    /// The programs of a kind there are.
    List(Kind),
    Show(Kind, String),
    /// The models a provider offers.
    Models(String),
    Set(Kind, String, Vec<String>),
    Add(Kind, New),
    Remove(Kind, String),
}

/// A program to register.
#[derive(Debug, Default, PartialEq)]
pub struct New {
    name: String,
    command: Vec<String>,
    /// Its configuration, as an object, when it has any.
    config: Option<Value>,
    /// For an extension, the tools of rumbo's it takes the place of,
    /// separated by commas.
    replaces: String,
}

/// Reads what follows `skills` on the command line, which is nothing.
pub fn parse_skills(args: &[String]) -> Result<Asked, Error> {
    if !args.is_empty() {
        return Err(Error::said(
            "rumbo skills takes nothing: it shows the skills the model is told of in this \
             directory, and those left out, with why",
        ));
    }

    Ok(Asked::Skills)
}

/// Reads what follows `config` on the command line, which is nothing.
pub fn parse_config(args: &[String]) -> Result<Asked, Error> {
    if !args.is_empty() {
        return Err(Error::said(
            "rumbo config takes nothing: it shows what is chosen and what applies; rumbo system \
             set, and set of provider, frontend, and extension, change it",
        ));
    }

    Ok(Asked::Config)
}

/// Reads what follows `system` on the command line.
pub fn parse_system(args: &[String]) -> Result<Asked, Error> {
    match args {
        [] => Ok(Asked::System),
        [set, changes @ ..] if set == "set" && !changes.is_empty() => {
            Ok(Asked::SetSystem(changes.to_vec()))
        }
        _ => Err(Error::Said(system_usage())),
    }
}

/// Reads what follows the name of a kind of program on the command line.
pub fn parse_programs(kind: Kind, args: &[String]) -> Result<Asked, Error> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();

    match words.as_slice() {
        ["list"] => Ok(Asked::List(kind)),
        ["show", name] => Ok(Asked::Show(kind, name.to_string())),
        ["models", name] if kind == Kind::Provider => Ok(Asked::Models(name.to_string())),
        ["rm", name] => Ok(Asked::Remove(kind, name.to_string())),

        ["set", name, _, ..] => Ok(Asked::Set(kind, name.to_string(), args[2..].to_vec())),
        ["add", ..] => added(kind, &args[1..]).map(|new| Asked::Add(kind, new)),

        _ => Err(Error::Said(usage(kind))),
    }
}

/// Reads a program to register: its flags, its name, and its command, which
/// is everything after the name, whatever it looks like.
fn added(kind: Kind, args: &[String]) -> Result<New, Error> {
    let mut new = New::default();
    let mut rest = args;

    while let [flag, after @ ..] = rest
        && let Some(flag) = flag.strip_prefix('-')
    {
        let flag = flag.strip_prefix('-').unwrap_or(flag);

        // A value is the next word, or what follows the flag's `=`.
        let (name, value, after) = match (flag.split_once('='), after) {
            (Some((name, value)), after) => (name, value, after),
            (None, [value, after @ ..]) => (flag, value.as_str(), after),
            (None, []) => return Err(Error::said(format!("-{flag} needs a value"))),
        };

        match name {
            "config" => new.config = options::configuration(value).map_err(Error::Said)?,
            "replaces" if kind == Kind::Extension => new.replaces = value.to_string(),
            _ => return Err(Error::Said(usage(kind))),
        }

        rest = after;
    }

    let [name, command @ ..] = rest else {
        return Err(Error::Said(usage(kind)));
    };

    if command.is_empty() {
        return Err(Error::Said(usage(kind)));
    }

    Ok(New {
        name: name.clone(),
        command: command.to_vec(),
        ..new
    })
}

/// Does what was asked, and returns the exit code.
pub async fn run(asked: Asked) -> Result<i32, Error> {
    let chosen = Arc::new(Chosen::new(Home::find()?));
    let setup = setup(chosen.clone());

    let said = match asked {
        Asked::Skills => {
            let places = Places {
                dir: env::current_dir()?,
                user: Some(chosen.home.user.clone()),
                brought: chosen.skills().map_err(Error::Said)?,
            };

            find_skills(&places.skills()).shown()
        }

        Asked::Config => format!(
            "{}\n\nwhat is not listed is the program's own default, which rumbo provider show \
             says",
            written(&chosen.shown().map_err(Error::Said)?)
        ),

        Asked::System => {
            let config = chosen.read().map_err(Error::Said)?;

            let rows: Vec<[String; 3]> = system::shown(&config.system)
                .into_iter()
                .map(|row| [row.name, row.value, row.from])
                .collect();

            table(&rows)
        }

        Asked::SetSystem(changes) => {
            let changes = options::changes(&changes).map_err(Error::Said)?;

            system::change(&chosen.home, &changes)?
        }

        Asked::List(kind) => list(&chosen, kind)?,
        Asked::Show(Kind::Frontend, name) => frontends::show(&chosen, &name)?,
        Asked::Set(Kind::Frontend, name, changes) => frontends::set(&chosen, &name, &changes)?,

        Asked::Add(Kind::Frontend, new) => {
            frontends::add(&chosen, &new.name, &new.command, new.config.as_ref())?
        }

        Asked::Show(Kind::Provider, name) => {
            setup.provider_show(&name).await.map_err(Error::Said)?
        }

        Asked::Models(name) => models(&setup, &chosen, &name).await?,

        Asked::Set(Kind::Provider, name, changes) => setup
            .provider_set(&name, &changes)
            .await
            .map_err(Error::Said)?,

        Asked::Add(Kind::Provider, new) => setup
            .provider_add(&new.name, new.command, new.config)
            .await
            .map_err(Error::Said)?,

        Asked::Show(Kind::Extension, name) => {
            setup.extension_show(&name).await.map_err(Error::Said)?
        }

        Asked::Set(Kind::Extension, name, changes) => setup
            .extension_set(&name, &changes)
            .await
            .map_err(Error::Said)?,

        Asked::Add(Kind::Extension, new) => setup
            .extension_add(&new.name, new.command, new.config, &new.replaces)
            .await
            .map_err(Error::Said)?,

        Asked::Remove(kind, name) => chosen.take_out(kind, &name).map_err(Error::Said)?,
    };

    output::say(&said)?;

    Ok(0)
}

/// What shows, tries, and keeps what is chosen. No front end is attached,
/// so what the programs print is printed here.
pub fn setup(chosen: Arc<Chosen>) -> Setup {
    Setup::new(
        chosen,
        Arc::new(|line: &str| eprintln!("{line}")),
        Arc::new(|name: &str, line: &str| eprintln!("{name}: {line}")),
        Arc::new(Tools::new()),
    )
}

/// The programs of a kind there are, each with how it is started and, when
/// it is a provider, the model set for it.
fn list(chosen: &Chosen, kind: Kind) -> Result<String, Error> {
    let mut rows = Vec::new();

    for (name, about) in chosen.listed(kind).map_err(Error::Said)? {
        // One that cannot be started has no model to say: `about` is why.
        let model = match kind {
            Kind::Provider => chosen.provider(&name).map(|set| set.model),
            _ => Ok(String::new()),
        };

        let model = match model.unwrap_or_default() {
            model if model.is_empty() => model,
            model => format!("model {model}"),
        };

        rows.push([name, about, model]);
    }

    if rows.is_empty() {
        return Ok(format!(
            "there are no {}s yet; add registers one",
            kind.called()
        ));
    }

    Ok(table(&rows))
}

/// The models a provider offers, with the one a new session starts with
/// marked.
async fn models(setup: &Setup, chosen: &Chosen, name: &str) -> Result<String, Error> {
    let set = chosen.provider(name).map_err(Error::Said)?.model;
    let models = setup.provider_models(name).await.map_err(Error::Said)?;

    if models.is_empty() {
        return Ok(format!(
            "{name} does not list its models; give the one you want as it names it"
        ));
    }

    let rows: Vec<[String; 2]> = models
        .into_iter()
        .map(|model| {
            let mark = if model.value == set {
                format!("the one {name} starts with")
            } else {
                String::new()
            };

            let about: Vec<String> = [model.label, mark, model.description]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect();

            [model.value, about.join("; ")]
        })
        .collect();

    Ok(table(&rows))
}

fn system_usage() -> String {
    format!(
        "usage:
  rumbo system                          every system setting, its value, and where it comes from
  rumbo system set <name>=<value>...    an empty value gives one back to its default

They are rumbo's own, the same everywhere. What a session chooses for itself,
with -p, -m, and -o or in a front end, wins over them there.

system settings:
{}",
        system::help()
    )
}

fn usage(kind: Kind) -> String {
    match kind {
        Kind::Provider => PROVIDER_USAGE,
        Kind::Frontend => FRONTEND_USAGE,
        Kind::Extension => EXTENSION_USAGE,
    }
    .to_string()
}

const PROVIDER_USAGE: &str = "usage:
  rumbo provider list                               the ones there are: yours, the plugins', and rumbo's
  rumbo provider show <name>                        start it, and say each setting, where its value
                                                    comes from, and what it offers
  rumbo provider models <name>                      the models it offers, asking it
  rumbo provider set <name> <setting>=<value>...    its model, a field of its configuration, or one
                                                    of its options; an empty value gives one back
  rumbo provider add [-config <json>] <name> <command>...
  rumbo provider rm <name>                          remove yours, or what you set for one that is
                                                    there anyway

A provider is any program that speaks the Agent Provider Protocol on its stdin
and stdout. {self} in the command is the rumbo executable. It is started before
anything is kept of it, which is the test that it works.";

const FRONTEND_USAGE: &str = "usage:
  rumbo frontend list                               the ones there are: yours, the plugins', and rumbo's
  rumbo frontend show <name>                        how it is started, and what is set for it
  rumbo frontend set <name> <field>=<value>...      a field of its configuration, which it checks when
                                                    it starts; an empty value gives one back
  rumbo frontend add [-config <json>] <name> <command>...
  rumbo frontend rm <name>                          remove yours, or what you set for one that is
                                                    there anyway

A front end is any program that speaks the Agent Frontend Protocol on file
descriptors 3 (read) and 4 (write), or on Windows the two handles that
RUMBO_FRONTEND_HANDLES names. {self} in the command is the rumbo executable.";

const EXTENSION_USAGE: &str = "usage:
  rumbo extension list                              the ones there are: yours, and the plugins'
  rumbo extension show <name>                       start it, and say what is set for it and what it
                                                    gives the model and you
  rumbo extension set <name> <field>=<value>...     a field of its configuration, or replaces, the
                                                    tools of rumbo's it takes the place of; an empty
                                                    value gives one back
  rumbo extension add [-config <json>] [-replaces <tool>,...] <name> <command>...
  rumbo extension rm <name>                         remove yours, or what you set for a plugin's

To use an MCP server, register {self} extend mcp followed by its command, or
set url in -config instead. The optional fields are prefix, tools (comma-separated),
and for HTTP, token_env or client_id.

An extension is any program that speaks the Agent Extension Protocol on its
stdin and stdout. {self} in the command is the rumbo executable. It is started
with the others before anything is kept of it, which is the test that it works.";

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn parsed(kind: Kind, written: &[&str]) -> Result<Asked, String> {
        let args: Vec<String> = written.iter().map(|word| word.to_string()).collect();

        parse_programs(kind, &args).map_err(|error| error.to_string())
    }

    #[test]
    fn a_command_is_everything_after_the_name() {
        let new = New {
            name: "notes".to_string(),
            command: vec!["run".to_string(), "-config".to_string(), "x".to_string()],
            config: Some(json!({"most": 3})),
            replaces: "bash,read".to_string(),
        };

        let written = [
            "add",
            "-config",
            "{\"most\": 3}",
            "--replaces=bash,read",
            "notes",
            "run",
            "-config",
            "x",
        ];

        assert_eq!(
            parsed(Kind::Extension, &written),
            Ok(Asked::Add(Kind::Extension, new))
        );

        // Only an extension replaces anything.
        assert!(parsed(Kind::Provider, &written).is_err());
    }

    #[test]
    fn what_is_not_a_command_is_answered_with_those_there_are() {
        for written in [
            &[][..],
            &["show"],
            &["set", "notes"],
            &["add", "notes"],
            &["add"],
            &["rm"],
            &["models", "notes"],
        ] {
            assert_eq!(
                parsed(Kind::Extension, written),
                Err(EXTENSION_USAGE.to_string())
            );
        }

        assert_eq!(
            parsed(Kind::Provider, &["add", "-config", "[]", "x", "y"])
                .unwrap_err()
                .split(':')
                .next(),
            Some("its configuration is not a JSON object")
        );

        assert_eq!(
            parsed(Kind::Provider, &["add", "-config"]).unwrap_err(),
            "-config needs a value"
        );
    }
}
