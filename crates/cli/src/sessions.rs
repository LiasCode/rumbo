//! What a person does with the stored sessions besides working in them:
//! listing them with how each one stands, renaming one, and deleting them,
//! one by one or by age. A host works in its own session alone, so the
//! others are reached from the command line.

use std::env;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Local, SecondsFormat, Utc};
use rumbo_agent::table;
use rumbo_session::{Info, Store, Summary};
use rumbo_tui::Stored;
use serde::Serialize;

use crate::error::Error;
use crate::home::Home;
use crate::output;

const USAGE: &str = "usage:
  rumbo sessions [-all] [-json]             list the sessions of this directory, or of every one;
                                            with -json, for a program to read
  rumbo sessions rename <session> <title>   give a session a title of your own
  rumbo sessions rm <session>...            delete sessions and their history
  rumbo sessions prune [-all] [-yes] <age>  delete the sessions not used in that long, such as
                                            12h, 30d, or 2w; without -yes, only list them

Sessions in use by a rumbo process are not deleted.";

/// What is asked of the stored sessions. `all` is for those of every
/// directory, and not only those of the one rumbo is started in.
#[derive(Debug, PartialEq, Eq)]
pub enum Sessions {
    List {
        all: bool,
        json: bool,
    },
    Rename {
        id: String,
        title: String,
    },
    Remove(Vec<String>),
    Prune {
        all: bool,
        yes: bool,
        age: Age,
    },
    /// Print the entries of one.
    Log(String),
    /// Print the request of a turn of one, or of the last.
    Request {
        id: String,
        turn: Option<u64>,
    },
}

/// How long ago a session was last used, as the person wrote it.
#[derive(Debug, PartialEq, Eq)]
pub struct Age {
    text: String,
    long: Duration,
}

/// Reads what follows `sessions` on the command line.
pub fn parse(args: &[String]) -> Result<Sessions, Error> {
    let usage = || Error::said(USAGE);
    let words: Vec<&str> = args.iter().map(String::as_str).collect();

    match words.as_slice() {
        ["rename", id, title @ ..] if !title.is_empty() => Ok(Sessions::Rename {
            id: id.to_string(),
            title: title.join(" "),
        }),

        ["rm", ids @ ..] if !ids.is_empty() => Ok(Sessions::Remove(
            ids.iter().map(|id| id.to_string()).collect(),
        )),

        ["prune", flags @ .., age] => {
            let [all, yes] = given(flags, ["all", "yes"]).ok_or_else(usage)?;

            Ok(Sessions::Prune {
                all,
                yes,
                age: Age::read(age)?,
            })
        }

        flags => {
            let [all, json] = given(flags, ["all", "json"]).ok_or_else(usage)?;

            Ok(Sessions::List { all, json })
        }
    }
}

/// Reads what follows `log` on the command line.
pub fn parse_log(args: &[String]) -> Result<Sessions, Error> {
    match args {
        [id] => Ok(Sessions::Log(id.clone())),
        _ => Err(Error::said(
            "usage: rumbo log <session>

It prints the entries of the session, one JSON object to a line.",
        )),
    }
}

/// Reads what follows `request` on the command line.
pub fn parse_request(args: &[String]) -> Result<Sessions, Error> {
    let (id, turn) = match args {
        [id] => (id, None),
        [id, turn] => (id, Some(turn)),
        _ => {
            return Err(Error::said(
                "usage: rumbo request <session> [<turn>]

It prints what the provider was sent for a turn of the session, rebuilt from its
entries. Without a turn, it is the last one.",
            ));
        }
    };

    let turn = turn
        .map(|turn| {
            turn.parse().map_err(|_| {
                Error::said(format!("a turn is a number, counted from 1, not {turn:?}"))
            })
        })
        .transpose()?;

    Ok(Sessions::Request {
        id: id.clone(),
        turn,
    })
}

/// Which of two flags were given, or nothing when something else was.
fn given(args: &[&str], flags: [&str; 2]) -> Option<[bool; 2]> {
    let mut found = [false; 2];

    for arg in args {
        let name = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-'))?;
        let index = flags.iter().position(|flag| *flag == name)?;

        found[index] = true;
    }

    Some(found)
}

impl Age {
    fn read(text: &str) -> Result<Self, Error> {
        let hours = |unit: char| match unit {
            'h' => Some(1),
            'd' => Some(24),
            'w' => Some(7 * 24),
            _ => None,
        };

        let long = text.char_indices().next_back().and_then(|(end, unit)| {
            let count: u64 = text[..end].parse().ok().filter(|count| *count > 0)?;
            let seconds = count.checked_mul(hours(unit)?)?.checked_mul(60 * 60)?;

            Some(Duration::from_secs(seconds))
        });

        match long {
            Some(long) => Ok(Self {
                text: text.to_string(),
                long,
            }),

            None => Err(Error::said(format!(
                "an age is a number of hours, days, or weeks, such as 12h, 30d, or 2w, not {text:?}"
            ))),
        }
    }
}

/// Does what was asked of the sessions, and returns the exit code.
pub fn run(asked: Sessions) -> Result<i32, Error> {
    let store = Store::new(Home::find()?.data);

    match asked {
        Sessions::List { all, json } => {
            let listed = standing(&store, all)?;

            if json {
                output::say(&for_a_program(&listed)?)?;
            } else {
                output::say(&for_a_person(&listed, all))?;
            }
        }

        Sessions::Rename { id, title } => {
            let title = store.rename(&id, &title)?.title;

            println!("session {id} is now {title:?}");
        }

        Sessions::Log(id) => {
            store.session(&id)?;
            output::stream(|out| {
                if store.write_log(&id, &mut *out)? == 0 {
                    writeln!(out)?;
                }

                Ok(())
            })?;
        }

        Sessions::Request { id, turn } => {
            store.session(&id)?;

            let sent = rumbo_agent::request(&store.entries(&id)?, turn)
                .map_err(|why| Error::said(format!("session {id}: {why}")))?;

            output::say(&sent.params)?;

            if !sent.kept_limit {
                eprintln!(
                    "rumbo: turn {} was recorded before rumbo kept the output limit a request \
                     set, so it shows none",
                    sent.turn
                );
            }
        }

        Sessions::Remove(ids) => return Ok(remove(&store, &ids)),
        Sessions::Prune { all, yes, age } => return prune(&store, all, yes, &age),
    }

    Ok(0)
}

/// The sessions asked for, most recently used first.
fn chosen(store: &Store, all: bool) -> Result<Vec<Info>, Error> {
    if all {
        return Ok(store.sessions(None)?);
    }

    let dir = env::current_dir()?.display().to_string();

    Ok(store.sessions(Some(&dir))?)
}

/// The stored sessions of the directory `dir`, or of every one, for the
/// terminal UI to find one. It does not read what each holds, which takes
/// long when there are many.
pub fn to_find(store: &Store, dir: Option<&str>) -> Result<Vec<Stored>, Error> {
    store
        .sessions(dir)?
        .into_iter()
        .map(|info| {
            Ok(Stored {
                in_use: store.in_use(&info.id)?,
                id: info.id,
                title: info.title,
                dir: info.dir,
                used: info.used,
            })
        })
        .collect()
}

/// A stored session, and how it stands.
struct Standing {
    info: Info,
    summary: Summary,
    /// Whether a rumbo process holds it.
    in_use: bool,
}

fn standing(store: &Store, all: bool) -> Result<Vec<Standing>, Error> {
    chosen(store, all)?
        .into_iter()
        .map(|info| {
            Ok(Standing {
                summary: store.summary(&info.id)?,
                in_use: store.in_use(&info.id)?,
                info,
            })
        })
        .collect()
}

/// A session as a front end reads it, as `docs/frontend-protocol.md` says.
#[derive(Serialize)]
struct Listed<'a> {
    session: &'a str,
    title: &'a str,
    dir: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<&'a str>,
    used: String,
    state: String,
    in_use: bool,
    turns: u64,
}

fn for_a_program(listed: &[Standing]) -> Result<String, Error> {
    let sessions: Vec<Listed<'_>> = listed
        .iter()
        .map(|each| Listed {
            session: &each.info.id,
            title: &each.info.title,
            dir: &each.info.dir,
            parent: each.info.parent.as_deref(),
            used: DateTime::<Utc>::from(each.info.used)
                .to_rfc3339_opts(SecondsFormat::Millis, true),
            state: each.summary.state.to_string(),
            in_use: each.in_use,
            turns: each.summary.requests,
        })
        .collect();

    serde_json::to_string_pretty(&sessions).map_err(|error| Error::said(error.to_string()))
}

fn for_a_person(listed: &[Standing], all: bool) -> String {
    if listed.is_empty() {
        return "no sessions yet".to_string();
    }

    let header = [
        "SESSION",
        "LAST USED",
        "STATE",
        "TURNS",
        "IN",
        "FROM CACHE",
        "OUT",
        if all { "DIRECTORY" } else { "TITLE" },
        if all { "TITLE" } else { "" },
    ];

    let rows = listed.iter().map(|each| {
        let spent = each.summary.spent;

        let state = match each.in_use {
            true => "in use".to_string(),
            false => each.summary.state.to_string(),
        };

        let title = titled(&each.info);

        let (first, second) = match all {
            true => (each.info.dir.clone(), title),
            false => (title, String::new()),
        };

        [
            each.info.id.clone(),
            local(each.info.used),
            state,
            each.summary.requests.to_string(),
            (spent.input + spent.cache_write).to_string(),
            spent.cache_read.to_string(),
            spent.output.to_string(),
            first,
            second,
        ]
    });

    let rows: Vec<_> = [header.map(str::to_string)]
        .into_iter()
        .chain(rows)
        .collect();

    table(&rows)
}

/// A session's title, with the session a branch came from.
fn titled(info: &Info) -> String {
    match &info.parent {
        Some(parent) => format!("{}  (branch of {parent})", info.title),
        None => info.title.clone(),
    }
}

/// A time as the person's clock shows it.
fn local(time: SystemTime) -> String {
    DateTime::<Local>::from(time)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

/// Deletes the sessions named, and says which it could not. One that cannot
/// be deleted does not keep the others.
fn remove(store: &Store, ids: &[String]) -> i32 {
    let mut code = 0;

    for id in ids {
        match store.delete(id) {
            Ok(()) => println!("deleted session {id}"),

            Err(error) => {
                eprintln!("rumbo: {error}");

                code = 1;
            }
        }
    }

    code
}

/// Deletes the sessions not used in a while, or only says which they are
/// when the person did not say `-yes`.
fn prune(store: &Store, all: bool, yes: bool, age: &Age) -> Result<i32, Error> {
    let now = SystemTime::now();

    let old: Vec<Info> = chosen(store, all)?
        .into_iter()
        .filter(|info| {
            now.duration_since(info.used)
                .is_ok_and(|unused| unused > age.long)
        })
        .collect();

    if old.is_empty() {
        println!("no session was last used more than {} ago", age.text);

        return Ok(0);
    }

    if yes {
        let ids: Vec<String> = old.into_iter().map(|info| info.id).collect();

        return Ok(remove(store, &ids));
    }

    let count = match old.len() {
        1 => "1 session was".to_string(),
        count => format!("{count} sessions were"),
    };

    println!("{count} last used more than {} ago:", age.text);

    for info in &old {
        println!("  {}  {}  {}", info.id, local(info.used), titled(info));
    }

    println!("run it again with -yes to delete them, with their history");

    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<Sessions, String> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();

        parse(&args).map_err(|error| error.to_string())
    }

    #[test]
    fn what_is_asked_of_the_sessions_is_read() {
        let list = |all, json| Ok(Sessions::List { all, json });

        assert_eq!(parsed(&[]), list(false, false));
        assert_eq!(parsed(&["-json", "--all"]), list(true, true));

        assert_eq!(
            parsed(&["rename", "ab12", "a", "title"]),
            Ok(Sessions::Rename {
                id: "ab12".to_string(),
                title: "a title".to_string()
            })
        );

        assert_eq!(
            parsed(&["prune", "-yes", "2w"]),
            Ok(Sessions::Prune {
                all: false,
                yes: true,
                age: Age {
                    text: "2w".to_string(),
                    long: Duration::from_secs(14 * 24 * 60 * 60)
                }
            })
        );

        for wrong in [
            &["list"][..],
            &["-yes"],
            &["rename", "ab12"],
            &["rm"],
            &["prune"],
            &["prune", "-json", "2w"],
        ] {
            assert_eq!(parsed(wrong), Err(USAGE.to_string()), "{wrong:?}");
        }

        for wrong in ["0d", "d", "-1d", "3", "3m", "3ñ", "99999999999999999999w"] {
            assert!(
                parsed(&["prune", wrong])
                    .unwrap_err()
                    .starts_with("an age is a number"),
                "{wrong}"
            );
        }
    }
}
