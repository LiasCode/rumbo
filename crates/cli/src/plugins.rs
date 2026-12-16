use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Map, Value};

use crate::config::{self, Config, Plugin};
use crate::error::Error;
use crate::home::Home;

/// The file at a plugin's root that says what it brings.
const MANIFEST: &str = "plugin.yaml";

/// The directory at a plugin's root that holds its skills.
const SKILLS: &str = "skills";

/// In a command of a manifest, the directory the plugin is in, wherever it
/// was added from.
const PLUGIN: &str = "{plugin}";

/// What a plugin says it brings. A plugin is a directory that brings
/// programs rumbo already has kinds of, all at once; its programs are
/// there without being registered.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "the key is accepted, and what it holds is not read yet"
    )]
    name: IgnoredAny,
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "the key is accepted, and what it holds is not read yet"
    )]
    description: IgnoredAny,
    /// How its programs are built, which adding a plugin does.
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "the key is accepted, and what it holds is not read yet"
    )]
    build: IgnoredAny,
    #[serde(default)]
    providers: Option<BTreeMap<String, Brought>>,
    #[serde(default)]
    frontends: Option<BTreeMap<String, Brought>>,
    #[serde(default)]
    extensions: Option<BTreeMap<String, Brought>>,
}

/// A program of a plugin: the command that starts it, and the
/// configuration the plugin gives it, which what the user sets goes over.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Brought {
    pub command: Vec<String>,
    #[serde(default)]
    pub config: Option<Map<String, Value>>,
    /// For an extension, the tools of rumbo's it asks to take the place of.
    /// Only those the user agreed to count.
    #[serde(default)]
    pub replaces: Option<Vec<String>>,
}

/// The kinds of programs a plugin brings that rumbo starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Provider,
    Frontend,
    Extension,
}

impl Kind {
    /// What a person calls one.
    pub fn called(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Frontend => "front end",
            Self::Extension => "extension",
        }
    }

    /// The section of the configuration file they are in.
    pub fn section(self) -> &'static str {
        match self {
            Self::Provider => "providers",
            Self::Frontend => "frontends",
            Self::Extension => "extensions",
        }
    }
}

/// The program of a kind called `name` that a plugin brings, after the name
/// of the plugin, with its command as it is run where the plugin is, and the
/// tools of rumbo's it replaces among those the user agreed to. The plugins
/// are looked at in the order of their names.
pub fn brought(
    config: &Config,
    home: &Home,
    kind: Kind,
    name: &str,
) -> Result<Option<(String, Brought)>, Error> {
    for (plugin, added) in &config.plugins {
        let (dir, mut programs) = programs(home, kind, plugin, added.as_ref())?;

        let Some(mut program) = programs.remove(name) else {
            continue;
        };

        let here = dir.display().to_string();

        for word in &mut program.command {
            *word = word.replace(PLUGIN, &here);
        }

        return Ok(Some((plugin.clone(), program)));
    }

    Ok(None)
}

/// The names of the programs of a kind the plugins bring.
pub fn names(config: &Config, home: &Home, kind: Kind) -> Result<BTreeSet<String>, Error> {
    let mut names = BTreeSet::new();

    for (plugin, added) in &config.plugins {
        let (_, programs) = programs(home, kind, plugin, added.as_ref())?;

        names.extend(programs.into_keys());
    }

    Ok(names)
}

/// The directories of the skills the plugins bring, whether a plugin has
/// any or not.
pub fn skills(config: &Config, home: &Home) -> Vec<PathBuf> {
    config
        .plugins
        .iter()
        .map(|(plugin, added)| {
            let source = added.as_ref().and_then(|added| added.source.as_deref());

            dir(home, plugin, source).join(SKILLS)
        })
        .collect()
}

/// Where a plugin is, and the programs of a kind it brings, as its manifest
/// has them.
fn programs(
    home: &Home,
    kind: Kind,
    name: &str,
    added: Option<&Plugin>,
) -> Result<(PathBuf, BTreeMap<String, Brought>), Error> {
    let dir = dir(home, name, added.and_then(|added| added.source.as_deref()));

    let manifest = manifest(&dir)
        .map_err(|why| Error::said(format!("the plugin {name}, in {}: {why}", dir.display())))?;

    let programs = match kind {
        Kind::Provider => manifest.providers,
        Kind::Frontend => manifest.frontends,
        Kind::Extension => manifest.extensions,
    };

    let mut programs = programs.unwrap_or_default();

    let agreed = added
        .and_then(|added| added.replaces.as_deref())
        .unwrap_or_default();

    for (program, brought) in &mut programs {
        if let Some(replaces) = &mut brought.replaces {
            if kind != Kind::Extension {
                return Err(Error::said(format!(
                    "the plugin {name}, in {}: {program} has replaces, which only an extension \
                     has",
                    dir.display()
                )));
            }

            replaces.retain(|tool| agreed.contains(tool));
        }
    }

    Ok((dir, programs))
}

/// Where a plugin is: the directory it was added from, or the copy of its
/// repository rumbo keeps.
fn dir(home: &Home, name: &str, source: Option<&str>) -> PathBuf {
    match source {
        Some(source) if !remote(source) => PathBuf::from(source),
        _ => home.data.join("plugins").join(name),
    }
}

/// Whether a source is the address of a Git repository, and not a
/// directory.
fn remote(source: &str) -> bool {
    source.contains("://") || source.starts_with("git@")
}

fn manifest(dir: &Path) -> Result<Manifest, String> {
    let written = fs::read_to_string(dir.join(MANIFEST))
        .map_err(|error| format!("its {MANIFEST} could not be read: {error}"))?;

    config::read(&written).map_err(|error| format!("{MANIFEST}: {error}"))
}
