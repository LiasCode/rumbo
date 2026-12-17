use rumbo_providers::Which;

use crate::commands::{self, Asked};
use crate::error::Error;
use crate::installer::{self, Plugins};
use crate::plugins::Kind;
use crate::sessions::{self, Sessions};

pub const USAGE: &str = "\
rumbo - a minimal agent harness

Usage:
  rumbo [flags] [objective]   work in the current directory, in a front end
  rumbo serve [flags]         be the host for a front end on stdin/stdout
  rumbo provide <name>        be a provider rumbo comes with, for a host on stdin/stdout
  rumbo extend mcp [command...]
                              adapt an MCP server for a host on stdin/stdout
  rumbo sessions [-all]       list the sessions of this directory, or of every one; they
                              are renamed and deleted with rename, rm, and prune
  rumbo log <session>         print the entries of a session, one JSON object to a line
  rumbo request <session> [turn]
                              print what the provider was sent for a turn, or the last
  rumbo skills                the skills the model is told of here, and those left out
  rumbo config                what is chosen and what applies, and where each comes from
  rumbo system ...            show and set the settings of rumbo itself
  rumbo provider ...          add, show, and set providers: their model, configuration,
                              and options
  rumbo frontend ...          add, show, and set front ends
  rumbo extension ...         add, show, and set extensions, which give the model tools
  rumbo plugin ...            add, show, update, and remove plugins, which bring programs
                              and skills
  rumbo update [version]      install the latest stable binary or a specific release
  rumbo version               print the version
  rumbo help                  print this

Flags:
  -c             continue the latest session started in this directory
  -r             resume the unfinished run of that session, without a new objective
  -s <session>   continue the given session
  -p <provider>  provider of the session (default: the default_provider setting)
  -m <model>     model of the session (default: the model set for its provider)
  -o <n>=<v>     a provider option of the session, such as -o effort=high; may be
                 repeated, and an empty value gives one back to the provider's
  -f <name>      front end for this start (default: the frontend setting, else
                 tui at a terminal, and plain, which writes the answer to
                 stdout, without one)

A session keeps what -p, -m, and -o choose, also one that is continued.

What is chosen is kept in config.yaml in rumbo's directory, which is
RUMBO_HOME, or .rumbo in your home directory. You can edit it, too.
";

/// What rumbo is asked to do.
#[derive(Debug, PartialEq)]
pub enum Command {
    Help,
    Version,
    Update(Option<String>),
    /// Do something with the stored sessions.
    Sessions(Sessions),
    /// Show or change what is chosen.
    Chosen(Asked),
    /// Do something with the plugins.
    Plugins(Plugins),
    /// Start a front end and be its host.
    Launch(Flags),
    /// Be the host of the front end that started rumbo.
    Serve(Flags),
    /// Be a provider for the host that started rumbo.
    Provide(Which),
    /// Adapt an MCP server for the host that started rumbo.
    Extend(Vec<String>),
}

/// What a start is given on the command line.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Flags {
    /// Continue the latest session of the directory.
    pub latest: bool,
    /// Continue the unfinished run of the session.
    pub resume: bool,
    pub session: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    /// The options chosen, each a name and its value, in the order given.
    pub options: Vec<(String, String)>,
    pub frontend: Option<String>,
    /// What comes after the flags, as one text.
    pub objective: String,
}

pub fn parse(args: &[String]) -> Result<Command, Error> {
    let Some(first) = args.first() else {
        return Ok(Command::Launch(Flags::default()));
    };

    match first.as_str() {
        "help" | "-h" | "-help" | "--help" => Ok(Command::Help),
        "version" | "-version" | "--version" => Ok(Command::Version),

        "update" => match &args[1..] {
            [] => Ok(Command::Update(None)),
            [version] if !version.is_empty() => Ok(Command::Update(Some(version.clone()))),
            _ => Err(Error::said("usage: rumbo update [version]")),
        },

        "sessions" => sessions::parse(&args[1..]).map(Command::Sessions),

        "log" => sessions::parse_log(&args[1..]).map(Command::Sessions),
        "request" => sessions::parse_request(&args[1..]).map(Command::Sessions),
        "skills" => commands::parse_skills(&args[1..]).map(Command::Chosen),
        "plugin" => installer::parse(&args[1..]).map(Command::Plugins),
        "config" => commands::parse_config(&args[1..]).map(Command::Chosen),
        "system" => commands::parse_system(&args[1..]).map(Command::Chosen),
        "provider" => programs(Kind::Provider, args),
        "frontend" => programs(Kind::Frontend, args),
        "extension" => programs(Kind::Extension, args),

        "attach" => Err(Error::said(
            "rumbo attach is no longer available; use rumbo -f tui for the terminal UI or rumbo -f <name> for another front end",
        )),

        "serve" => {
            let flags = flags(&args[1..])?;

            if flags.frontend.is_some() {
                return Err(Error::said(
                    "serve is the host of the front end that started it; -f is for rumbo to start one",
                ));
            }

            Ok(Command::Serve(flags))
        }

        "provide" => provide(&args[1..]).map(Command::Provide),

        "extend" => match args.get(1).map(String::as_str) {
            Some("mcp") => Ok(Command::Extend(args[2..].to_vec())),
            _ => Err(Error::said("usage: rumbo extend mcp [command...]")),
        },

        _ => Ok(Command::Launch(flags(args)?)),
    }
}

/// Reads what follows `provide` on the command line: the name of a provider
/// rumbo comes with.
fn provide(args: &[String]) -> Result<Which, Error> {
    let names = Which::ALL.map(Which::name).join(", ");

    let [name] = args else {
        return Err(Error::said(format!(
            "usage: rumbo provide <name>, where the name is one of: {names}"
        )));
    };

    Which::named(name).ok_or_else(|| {
        Error::said(format!(
            "rumbo comes with no provider called {name:?}; it has: {names}"
        ))
    })
}

fn programs(kind: Kind, args: &[String]) -> Result<Command, Error> {
    commands::parse_programs(kind, &args[1..]).map(Command::Chosen)
}

/// Reads the flags, which come before the objective. A word that is not a
/// flag starts the objective, and so does what comes after `--`, whatever
/// it looks like.
fn flags(args: &[String]) -> Result<Flags, Error> {
    let mut flags = Flags::default();
    let mut rest = args.iter();
    let mut objective: Vec<&str> = Vec::new();

    while let Some(arg) = rest.next() {
        if arg == "--" {
            objective.extend(rest.by_ref().map(String::as_str));
            break;
        }

        let Some(flag) = arg.strip_prefix('-').filter(|flag| !flag.is_empty()) else {
            objective.push(arg);
            objective.extend(rest.by_ref().map(String::as_str));
            break;
        };

        // A value is the next word, or what follows the flag's `=`.
        let (name, written) = match flag.split_once('=') {
            Some((name, written)) => (name, Some(written)),
            None => (flag, None),
        };

        if matches!(name, "c" | "r") {
            if written.is_some() {
                return Err(Error::said(format!("-{name} takes no value")));
            }

            match name {
                "c" => flags.latest = true,
                _ => flags.resume = true,
            }

            continue;
        }

        if !matches!(name, "s" | "p" | "m" | "o" | "f") {
            return Err(Error::said(format!(
                "-{name} is not a flag of rumbo; rumbo help lists them"
            )));
        }

        let Some(value) = written.or_else(|| rest.next().map(String::as_str)) else {
            return Err(Error::said(format!("-{name} needs a value")));
        };

        match name {
            "s" => flags.session = Some(value.to_string()),
            "p" => flags.provider = Some(value.to_string()),
            "m" => flags.model = Some(value.to_string()),
            "f" => flags.frontend = Some(value.to_string()),

            _ => match value.split_once('=') {
                Some((option, value)) if !option.is_empty() => {
                    flags.options.push((option.to_string(), value.to_string()));
                }

                _ => {
                    return Err(Error::said(format!(
                        "-o takes name=value, such as -o effort=high, got {value:?}"
                    )));
                }
            },
        }
    }

    flags.objective = objective.join(" ").trim().to_string();

    Ok(flags)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<Command, String> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();

        parse(&args).map_err(|error| error.to_string())
    }

    #[test]
    fn update_takes_one_optional_version() {
        assert_eq!(parsed(&["update"]), Ok(Command::Update(None)));
        assert_eq!(
            parsed(&["update", "v0.15.0-rc.1"]),
            Ok(Command::Update(Some("v0.15.0-rc.1".into())))
        );
        assert!(parsed(&["update", "one", "two"]).is_err());
        assert!(matches!(parsed(&["--", "update"]), Ok(Command::Launch(_))));
    }

    #[test]
    fn flags_come_before_the_objective() {
        let command = parsed(&[
            "-c",
            "-m",
            "big",
            "-o",
            "effort=high",
            "-o=note=a=b",
            "-f=plain",
            "fix",
            "-the",
            "bug",
        ]);

        assert_eq!(
            command,
            Ok(Command::Launch(Flags {
                latest: true,
                model: Some("big".to_string()),
                options: vec![
                    ("effort".to_string(), "high".to_string()),
                    ("note".to_string(), "a=b".to_string()),
                ],
                frontend: Some("plain".to_string()),
                objective: "fix -the bug".to_string(),
                ..Flags::default()
            }))
        );
    }

    #[test]
    fn what_comes_after_two_dashes_is_the_objective() {
        let Ok(Command::Launch(flags)) = parsed(&["-r", "--", "sessions", "-c"]) else {
            panic!("it is a start");
        };

        assert!(flags.resume && !flags.latest);
        assert_eq!(flags.objective, "sessions -c");
    }

    #[test]
    fn the_old_attach_command_is_not_an_objective() {
        let error = parsed(&["attach", "tui"]).unwrap_err();
        assert!(error.contains("rumbo -f tui"));

        let Ok(Command::Launch(flags)) = parsed(&["--", "attach", "tui"]) else {
            panic!("the explicit objective was refused");
        };

        assert_eq!(flags.objective, "attach tui");
    }

    #[test]
    fn serve_takes_the_flags_but_the_front_end() {
        let Ok(Command::Serve(flags)) = parsed(&["serve", "-s", "ab12", "-p", "local"]) else {
            panic!("it is serve");
        };

        assert_eq!(flags.session.as_deref(), Some("ab12"));
        assert_eq!(flags.provider.as_deref(), Some("local"));
        assert!(parsed(&["serve", "-f", "plain"]).is_err());
    }

    #[test]
    fn what_is_not_understood_is_refused() {
        assert_eq!(
            parsed(&["-x"]).unwrap_err(),
            "-x is not a flag of rumbo; rumbo help lists them"
        );

        assert_eq!(parsed(&["-s"]).unwrap_err(), "-s needs a value");
        assert_eq!(parsed(&["-c=yes"]).unwrap_err(), "-c takes no value");
        assert!(parsed(&["-o", "effort"]).is_err());
        assert!(parsed(&["-o", "=high"]).is_err());
    }

    #[test]
    fn extend_takes_the_whole_server_command() {
        assert_eq!(parsed(&["extend", "mcp"]), Ok(Command::Extend(vec![])));
        assert_eq!(
            parsed(&["extend", "mcp", "server", "-x"]),
            Ok(Command::Extend(vec!["server".into(), "-x".into()]))
        );
        assert!(parsed(&["extend", "other"]).is_err());
    }

    #[test]
    fn provide_is_given_one_that_rumbo_comes_with() {
        assert_eq!(
            parsed(&["provide", "openai"]),
            Ok(Command::Provide(Which::OpenAi))
        );

        assert_eq!(
            parsed(&["provide", "other"]).unwrap_err(),
            "rumbo comes with no provider called \"other\"; it has: anthropic, chatgpt, openai"
        );

        assert!(parsed(&["provide"]).unwrap_err().starts_with("usage: "));
        assert!(parsed(&["provide", "openai", "x"]).is_err());
    }

    #[test]
    fn help_and_version_are_commands() {
        assert_eq!(parsed(&["--help"]), Ok(Command::Help));
        assert_eq!(parsed(&["version"]), Ok(Command::Version));
        assert_eq!(parsed(&[]), Ok(Command::Launch(Flags::default())));
    }
}
