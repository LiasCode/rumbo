//! Adding a plugin, bringing it up to date, and taking it out. What a
//! plugin brings is in `plugins.rs`. One is added only when it fits beside
//! what there is and what it brings starts, so a plugin that is there works.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use rumbo_agent::{find_skills, options, table};
use serde_json::{Map, Value};
use tempfile::TempDir;
use tokio::process::Command;

use crate::chosen::{Chosen, REPLACES};
use crate::commands;
use crate::config::{Config, Plugin};
use crate::edit::{self, Edit};
use crate::error::Error;
use crate::home::Home;
use crate::output;
use crate::plugins::{self, Installed, Kind, MANIFEST, Manifest};
use crate::programs;

const USAGE: &str = "usage:
  rumbo plugin list                                 the plugins you added
  rumbo plugin show <name>                          where it is, and what it brings
  rumbo plugin add [-replaces <tool>,...] <source>  a directory, or the address of a Git repository
  rumbo plugin update <name>                        bring one added from an address up to date
  rumbo plugin rm <name>                            take one out, with what you set for what it
                                                    brought

A plugin is a directory with a plugin.yaml that names the programs it brings,
providers, front ends, and extensions, and with skills in skills/. What it
brings is there once it is added, and is set as what you register is. One whose
plugin.yaml has a build command is built where it is.

A plugin runs with your rights: add one whose code you trust. When one of its
extensions takes the place of a tool of rumbo's own, such as bash, adding it
says so and asks you to agree with -replaces.";

/// The section of the configuration file they are in.
const SECTION: &str = "plugins";

/// What is asked of the plugins.
#[derive(Debug, PartialEq, Eq)]
pub enum Plugins {
    List,
    Show(String),
    Add {
        source: String,
        /// The tools of rumbo's own its extensions may replace.
        agreed: Vec<String>,
    },
    Update(String),
    Remove(String),
}

/// Reads what follows `plugin` on the command line.
pub fn parse(args: &[String]) -> Result<Plugins, Error> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();

    let add = |source: &str, agreed: &str| Plugins::Add {
        source: source.to_string(),
        agreed: options::names(agreed),
    };

    Ok(match words.as_slice() {
        ["list"] => Plugins::List,
        ["show", name] => Plugins::Show(name.to_string()),
        ["update", name] => Plugins::Update(name.to_string()),
        ["rm", name] => Plugins::Remove(name.to_string()),

        ["add", "-replaces" | "--replaces", agreed, source] => add(source, agreed),

        ["add", flag, source] => {
            let agreed = flag
                .trim_start_matches('-')
                .strip_prefix("replaces=")
                .filter(|_| flag.starts_with('-'))
                .ok_or_else(|| Error::said(USAGE))?;

            add(source, agreed)
        }

        ["add", source] if !source.starts_with('-') => add(source, ""),
        _ => return Err(Error::said(USAGE)),
    })
}

/// Does what was asked, and returns the exit code.
pub async fn run(asked: Plugins) -> Result<i32, Error> {
    let home = Home::find()?;

    let said = match asked {
        Plugins::List => list(&home)?,
        Plugins::Show(name) => show(&home, &name)?,
        Plugins::Add { source, agreed } => add(&home, &source, agreed).await?,
        Plugins::Update(name) => update(&home, &name).await?,
        Plugins::Remove(name) => remove(&home, &name)?,
    };

    output::say(&said)?;

    Ok(0)
}

fn list(home: &Home) -> Result<String, Error> {
    let rows: Vec<[String; 3]> = plugins::installed(&Config::read(&home.config)?, home)?
        .into_iter()
        .map(|plugin| {
            let about = about(&plugin.manifest);

            [plugin.name, plugin.source, about]
        })
        .collect();

    if rows.is_empty() {
        return Ok(
            "there are no plugins yet; add takes one from a directory or a Git \
                   repository"
                .to_string(),
        );
    }

    Ok(table(&rows))
}

fn show(home: &Home, name: &str) -> Result<String, Error> {
    let plugin = installed(home, name)?;
    let dir = plugin.dir.display();

    let place = if plugins::remote(&plugin.source) {
        format!("from {}, kept in {dir}", plugin.source)
    } else {
        format!("in {dir}")
    };

    Ok(format!(
        "{name}: {}\n{place}\nit brings:\n{}",
        about(&plugin.manifest),
        brings(&plugin)
    ))
}

/// The plugin that was added as `name`.
fn installed(home: &Home, name: &str) -> Result<Installed, Error> {
    plugins::installed(&Config::read(&home.config)?, home)?
        .into_iter()
        .find(|plugin| plugin.name == name)
        .ok_or_else(|| unknown(name))
}

fn unknown(name: &str) -> Error {
    Error::said(format!(
        "there is no plugin called {name}; rumbo plugin list says which there are"
    ))
}

/// What a plugin says of itself, on one line.
fn about(manifest: &Manifest) -> String {
    let about = manifest.description.as_deref().unwrap_or_default();

    about.split_whitespace().collect::<Vec<&str>>().join(" ")
}

/// What a plugin brings, a line to each thing.
fn brings(plugin: &Installed) -> String {
    let mut lines = Vec::new();

    for kind in Kind::ALL {
        for (name, _) in plugin.manifest.programs(kind) {
            let program = plugin.program(kind, name).unwrap_or_default();
            let replaces = program.replaces.unwrap_or_default();
            let mut line = format!("  the {} {name}", kind.called());

            if !replaces.is_empty() {
                line.push_str(&format!(
                    ", in place of rumbo's own {}",
                    replaces.join(", ")
                ));
            }

            lines.push(line);
        }
    }

    let skills = find_skills(&[plugin.skills()]);

    lines.extend(skills.names().map(|name| format!("  the skill {name}")));

    if lines.is_empty() {
        return "  nothing".to_string();
    }

    lines.join("\n")
}

/// Where a plugin that is being added is.
enum Fetched {
    /// The directory itself, by its full path.
    Directory(PathBuf),
    /// A copy of its repository, in a place of its own until its name is
    /// known. It goes away unless the plugin is added.
    Copy(TempDir),
}

impl Fetched {
    fn dir(&self) -> &Path {
        match self {
            Self::Directory(dir) => dir,
            Self::Copy(copy) => copy.path(),
        }
    }
}

/// Adds the plugin at `source`, whose extensions may replace the tools
/// `agreed`, which must be all it asks for.
async fn add(home: &Home, source: &str, agreed: Vec<String>) -> Result<String, Error> {
    let fetched = fetch(home, source).await?;

    let manifest = Manifest::read(fetched.dir())
        .map_err(|why| Error::said(format!("{source} is no plugin: {why}")))?;

    let name = manifest.name.clone();
    let failed = |why: String| Error::said(format!("the plugin {name} was not added: {why}"));

    fits(&Config::read(&home.config)?, home, &manifest, &agreed, ADD).map_err(failed)?;

    if let Some(tool) = agreed
        .iter()
        .find(|tool| !manifest.asked().contains(tool.as_str()))
    {
        return Err(failed(format!(
            "-replaces names {tool}, which nothing of it asks to replace"
        )));
    }

    let (source, dir) = match fetched {
        Fetched::Directory(dir) => (dir.display().to_string(), dir),
        Fetched::Copy(copy) => (
            source.to_string(),
            settle(copy, &plugins::copies(home).join(&name)).map_err(failed)?,
        ),
    };

    let plugin = Installed {
        name: name.clone(),
        source,
        dir,
        agreed,
        manifest,
    };

    let added = async {
        // It is built once all that can be checked without running it
        // passes.
        build(&plugin).await?;
        tried(home, &plugin).await?;

        keep(home, &plugin)
    };

    if let Err(why) = added.await {
        // A copy that is not added in the end is not left behind.
        if plugins::remote(&plugin.source) {
            let _ = fs::remove_dir_all(&plugin.dir);
        }

        return Err(failed(why));
    }

    Ok(format!(
        "added the plugin {name}, which brings:\n{}",
        brings(&plugin)
    ))
}

/// Finds the directory of the plugin at `source`, or makes a copy of the
/// repository at that address.
async fn fetch(home: &Home, source: &str) -> Result<Fetched, Error> {
    if !plugins::remote(source) {
        return Ok(Fetched::Directory(full(Path::new(source))?));
    }

    let copies = plugins::copies(home);

    fs::create_dir_all(&copies)?;

    let copy = tempfile::Builder::new()
        .prefix(".adding-")
        .tempdir_in(&copies)?;

    let mut clone = Command::new("git");

    clone
        .args(["clone", "--quiet", "--depth", "1", "--", source])
        .arg(copy.path());

    git(clone)
        .await
        .map_err(|why| Error::said(format!("{source} could not be copied with git: {why}")))?;

    Ok(Fetched::Copy(copy))
}

/// The full path of a directory, without the steps back a person wrote.
fn full(path: &Path) -> io::Result<PathBuf> {
    let mut full = PathBuf::new();

    for part in std::path::absolute(path)?.components() {
        match part {
            Component::ParentDir => {
                full.pop();
            }
            part => full.push(part),
        }
    }

    Ok(full)
}

/// Runs a git command, and returns what it says, also when it fails.
async fn git(mut command: Command) -> Result<String, String> {
    let output = command
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|error| format!("git could not be run: {error}"))?;

    let said = |written: &[u8]| String::from_utf8_lossy(written).trim().to_string();

    if !output.status.success() {
        return Err(said(&output.stderr));
    }

    Ok(said(&output.stdout))
}

/// Moves a copy to where the plugin is kept.
fn settle(copy: TempDir, dir: &Path) -> Result<PathBuf, String> {
    if dir.exists() {
        return Err(format!(
            "{} is in the way, left by a plugin that is not there any more; remove it, and add \
             the plugin again",
            dir.display()
        ));
    }

    fs::rename(copy.path(), dir).map_err(|error| error.to_string())?;

    // It is not where it would be removed from any more.
    let _ = copy.keep();

    Ok(dir.to_path_buf())
}

/// How a person comes to agree to what a plugin replaces: one that is not
/// there yet, and one that asks for more than it did.
const ADD: &str = "add it";
const ADD_AGAIN: &str = "take it out and add it again";

/// Refuses a plugin that cannot be beside what there is: one of a name that
/// is taken, one that brings a program there already is, or one that asks
/// to replace a tool the user did not agree to. `how` says how they
/// agree.
fn fits(
    config: &Config,
    home: &Home,
    manifest: &Manifest,
    agreed: &[String],
    how: &str,
) -> Result<(), String> {
    let name = &manifest.name;
    let others = plugins::installed(config, home).map_err(|error| error.to_string())?;

    if let Some(other) = others.iter().find(|other| other.name == *name) {
        return Err(format!(
            "there is a plugin of that name already, from {}; rumbo plugin rm {name} takes it out",
            other.source
        ));
    }

    manifest.beside(&others)?;

    for kind in Kind::ALL {
        for (program, _) in manifest.programs(kind) {
            if programs::is_registered(config, kind, program) {
                return Err(format!(
                    "it brings the {} {program}, and you registered one of that name; remove \
                     yours first",
                    kind.called()
                ));
            }
        }
    }

    // What it replaces is the user's to say, never the plugin's alone.
    let asked = manifest.asked();

    if asked
        .iter()
        .any(|tool| !agreed.iter().any(|each| each == tool))
    {
        let names = asked.into_iter().collect::<Vec<&str>>().join(",");

        return Err(format!(
            "it has an extension take the place of rumbo's own {names}; {how} with -replaces \
             {names} to agree"
        ));
    }

    Ok(())
}

/// Runs what the plugin says builds it, where the plugin is, with its
/// output where the person follows it. A plugin is built where it is added,
/// so its author publishes no program for each system.
async fn build(plugin: &Installed) -> Result<(), String> {
    let build = plugin.manifest.build.as_deref().unwrap_or_default();

    if build.is_empty() {
        return Ok(());
    }

    let written = build.join(" ");
    let failed = |why: String| format!("its build, {written}, failed: {why}");

    let command =
        programs::resolved(plugin.placed(build)).map_err(|error| failed(error.to_string()))?;

    eprintln!("building the plugin {}: {written}", plugin.name);

    let status = Command::new(&command[0])
        .args(&command[1..])
        .current_dir(&plugin.dir)
        .stdin(Stdio::null())
        .stdout(io::stderr())
        .stderr(io::stderr())
        .status()
        .await
        .map_err(|error| failed(error.to_string()))?;

    if !status.success() {
        return Err(failed(status.to_string()));
    }

    Ok(())
}

/// Starts what a plugin brings, with what there already is, and stops it:
/// each of its providers, and its extensions with all the others. A front
/// end needs the terminal, so it is tried when it is first used.
async fn tried(home: &Home, plugin: &Installed) -> Result<(), String> {
    let added = Plugin {
        source: Some(plugin.source.clone()),
        replaces: Some(plugin.agreed.clone()),
    };

    let chosen = Chosen::with(home.clone(), plugin.name.clone(), added);
    let setup = commands::setup(Arc::new(chosen));

    for (name, _) in plugin.manifest.programs(Kind::Provider) {
        setup
            .provider_starts(name)
            .await
            .map_err(|why| format!("its provider {name} did not start: {why}"))?;
    }

    if plugin.manifest.programs(Kind::Extension).next().is_some() {
        setup.extensions_start().await?;
    }

    Ok(())
}

/// Keeps a plugin in the configuration file: where it comes from, and what
/// the user agreed to. It is checked again against what the file holds by
/// now, which another rumbo may have changed.
fn keep(home: &Home, plugin: &Installed) -> Result<(), String> {
    let mut kept = Map::new();

    kept.insert("source".to_string(), plugin.source.clone().into());

    if !plugin.agreed.is_empty() {
        kept.insert(REPLACES.to_string(), plugin.agreed.clone().into());
    }

    edit::change(&home.config, |config| {
        fits(config, home, &plugin.manifest, &plugin.agreed, ADD).map_err(Error::Said)?;

        Ok(vec![Edit::put(
            &[SECTION, &plugin.name],
            Value::Object(kept),
        )])
    })
    .map_err(|error| error.to_string())
}

/// Brings the copy of a plugin's repository up to date, and tries what it
/// brings now. One that does not pass goes back to what it was.
async fn update(home: &Home, name: &str) -> Result<String, Error> {
    let current = installed(home, name)?;
    let dir = current.dir.display();

    if !plugins::remote(&current.source) {
        return Err(Error::said(format!(
            "the plugin {name} is the directory {dir}, read as it is each time: there is nothing \
             to update"
        )));
    }

    let in_copy = |args: &[&str]| {
        let mut command = Command::new("git");

        command.arg("-C").arg(&current.dir).args(args);

        git(command)
    };

    let before = in_copy(&["rev-parse", "HEAD"]).await.map_err(|why| {
        Error::said(format!(
            "the copy of {name} in {dir} is no Git repository any more: {why}"
        ))
    })?;

    in_copy(&["pull", "--quiet", "--ff-only"])
        .await
        .map_err(|why| {
            Error::said(format!(
                "{name} could not be brought up to date with git: {why}"
            ))
        })?;

    if in_copy(&["rev-parse", "HEAD"]).await == Ok(before.clone()) {
        return Ok(format!("the plugin {name} is up to date"));
    }

    let mut built = false;

    let why = match renewed(home, &current, &mut built).await {
        Ok(next) => {
            return Ok(format!(
                "updated the plugin {name}, which brings:\n{}",
                brings(&next)
            ));
        }
        Err(why) => why,
    };

    let why = format!("what it is now does not pass: {why}");

    in_copy(&["reset", "--quiet", "--hard", &before])
        .await
        .map_err(|failed| {
            Error::said(format!(
                "the plugin {name} could not go back to what it was, and {why}; git says: {failed}"
            ))
        })?;

    // A build of what it is now may have changed what the one of what it
    // was made.
    if built {
        build(&current).await.map_err(|failed| {
            Error::said(format!(
                "the plugin {name} went back to what it was, since {why}; building that again \
                 failed too, so it may not work until it is: {failed}"
            ))
        })?;
    }

    Err(Error::said(format!(
        "the plugin {name} was left as it was, since {why}"
    )))
}

/// Checks, builds, and tries a plugin whose copy changed, and returns it as
/// it is now. `built` says whether a build ran.
async fn renewed(home: &Home, current: &Installed, built: &mut bool) -> Result<Installed, String> {
    let manifest = Manifest::read(&current.dir)?;

    if manifest.name != current.name {
        return Err(format!("its {MANIFEST} calls it {} now", manifest.name));
    }

    // It has to fit beside the others, and it is one of them.
    let mut config = Config::read(&home.config).map_err(|error| error.to_string())?;

    config.plugins.remove(&current.name);

    fits(&config, home, &manifest, &current.agreed, ADD_AGAIN)?;

    let next = Installed {
        manifest,
        ..current.clone()
    };

    *built = next.manifest.build.is_some();

    build(&next).await?;
    tried(home, &next).await?;

    Ok(next)
}

/// Takes a plugin out: what the file keeps of it, what the user set for the
/// programs it brought, which are gone with it, and the copy of its
/// repository.
fn remove(home: &Home, name: &str) -> Result<String, Error> {
    let mut said = vec![format!("removed the plugin {name}")];
    let mut copy = None;

    edit::change(&home.config, |config| {
        let added = config.plugins.get(name).ok_or_else(|| unknown(name))?;
        let source = added.as_ref().and_then(|added| added.source.as_deref());
        let dir = plugins::dir(home, name, source);
        let mut edits = Vec::new();

        // A manifest that can no longer be read names nothing to forget.
        if let Ok(manifest) = Manifest::read(&dir) {
            for kind in Kind::ALL {
                for (program, _) in manifest.programs(kind) {
                    if programs::in_file(config, kind, program)
                        && !programs::is_registered(config, kind, program)
                    {
                        edits.push(Edit::take(&[kind.section(), program]));

                        said.push(format!(
                            "and what you had set for its {} {program}",
                            kind.called()
                        ));
                    }
                }
            }
        }

        // Only a directory of rumbo's own is removed, whatever the file
        // says the plugin is called.
        if source.is_none_or(plugins::remote) && plugins::is_name(name) {
            copy = Some(dir);
        }

        edits.push(Edit::take(&[SECTION, name]));

        Ok(edits)
    })?;

    if let Some(copy) = copy {
        match fs::remove_dir_all(&copy) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(Error::said(format!(
                    "the plugin {name} is out, but its copy in {} could not be removed: {error}",
                    copy.display()
                )));
            }
            _ => {}
        }
    }

    Ok(said.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_asked_of_the_plugins_is_read() {
        let parsed = |words: &[&str]| {
            let args: Vec<String> = words.iter().map(|word| word.to_string()).collect();

            parse(&args).map_err(|error| error.to_string())
        };

        let add = |agreed: &[&str]| {
            Ok(Plugins::Add {
                source: "./team".to_string(),
                agreed: agreed.iter().map(|tool| tool.to_string()).collect(),
            })
        };

        assert_eq!(parsed(&["add", "./team"]), add(&[]));

        assert_eq!(
            parsed(&["add", "-replaces", "bash, read", "./team"]),
            add(&["bash", "read"])
        );

        assert_eq!(
            parsed(&["add", "--replaces=bash", "./team"]),
            add(&["bash"])
        );

        for wrong in [
            &[][..],
            &["add"],
            &["add", "-x"],
            &["add", "replaces=bash", "./team"],
            &["add", "./team", "./other"],
            &["rm"],
            &["list", "all"],
        ] {
            assert_eq!(parsed(wrong), Err(USAGE.to_string()), "{wrong:?}");
        }
    }
}
