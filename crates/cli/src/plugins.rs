use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::config::{self, Config};
use crate::error::Error;
use crate::home::Home;
use crate::programs::BuiltIn;

/// The file at a plugin's root that says what it brings.
pub const MANIFEST: &str = "plugin.yaml";

/// The directory at a plugin's root that holds its skills.
const SKILLS: &str = "skills";

/// In a command of a manifest, the directory the plugin is in, wherever it
/// was added from.
const PLUGIN: &str = "{plugin}";

/// What a plugin says it brings. A plugin is a directory that brings
/// programs rumbo already has kinds of, all at once; its programs are
/// there without being registered.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// The command that builds its programs where the plugin is.
    #[serde(default)]
    pub build: Option<Vec<String>>,
    #[serde(default)]
    providers: Option<BTreeMap<String, Brought>>,
    #[serde(default)]
    frontends: Option<BTreeMap<String, Brought>>,
    #[serde(default)]
    extensions: Option<BTreeMap<String, Brought>>,
}

impl Manifest {
    /// Reads what the plugin in `dir` says it brings, refusing what cannot
    /// be what its writer meant.
    pub fn read(dir: &Path) -> Result<Self, String> {
        let written = fs::read_to_string(dir.join(MANIFEST))
            .map_err(|error| format!("its {MANIFEST} could not be read: {error}"))?;

        let read: Self = config::read(&written).map_err(|error| format!("{MANIFEST}: {error}"))?;

        read.check().map_err(|why| format!("{MANIFEST}: {why}"))?;

        Ok(read)
    }

    fn check(&self) -> Result<(), String> {
        const NAMED: &str = "lowercase letters, digits, _ and -, starting with a letter";

        if !is_name(&self.name) {
            return Err(format!(
                "the name is {:?}, and a plugin's is {NAMED}",
                self.name
            ));
        }

        for kind in Kind::ALL {
            let called = kind.called();

            for (name, program) in self.programs(kind) {
                if !is_name(name) {
                    return Err(format!("the {called} {name:?} is not named in {NAMED}"));
                }

                if program.command.is_empty() {
                    return Err(format!("the {called} {name} has no command to start it"));
                }

                if kind != Kind::Extension && program.replaces.is_some() {
                    return Err(format!(
                        "the {called} {name} has replaces, which only an extension has"
                    ));
                }

                if kind == Kind::Frontend && BuiltIn::named(name).is_some() {
                    return Err(format!(
                        "rumbo comes with a {called} called {name}, so a plugin cannot bring one"
                    ));
                }
            }
        }

        Ok(())
    }

    /// The programs of a kind it brings, by name.
    pub fn programs(&self, kind: Kind) -> impl Iterator<Item = (&String, &Brought)> {
        let programs = match kind {
            Kind::Provider => &self.providers,
            Kind::Frontend => &self.frontends,
            Kind::Extension => &self.extensions,
        };

        programs.iter().flatten()
    }

    /// The tools of rumbo's its extensions ask to take the place of.
    pub fn asked(&self) -> BTreeSet<&str> {
        self.programs(Kind::Extension)
            .flat_map(|(_, extension)| extension.replaces.iter().flatten())
            .map(String::as_str)
            .collect()
    }

    /// Whether it brings a program of a kind called `name`.
    fn brings(&self, kind: Kind, name: &str) -> bool {
        self.programs(kind).any(|(brought, _)| brought == name)
    }

    /// Why it cannot be beside `others`, when it brings a program one of
    /// them does: which of the two is meant could not be told.
    pub fn beside(&self, others: &[Installed]) -> Result<(), String> {
        for kind in Kind::ALL {
            for (name, _) in self.programs(kind) {
                if let Some(other) = others
                    .iter()
                    .find(|other| other.manifest.brings(kind, name))
                {
                    return Err(format!(
                        "it brings the {} {name}, which the plugin {} already brings",
                        kind.called(),
                        other.name
                    ));
                }
            }
        }

        Ok(())
    }
}

/// Whether a plugin, or a program it brings, can be called `name`.
pub fn is_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_lowercase())
        && name.chars().all(|each| {
            each.is_ascii_lowercase() || each.is_ascii_digit() || each == '_' || each == '-'
        })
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
    /// All of them, in the order they are told.
    pub const ALL: [Self; 3] = [Self::Provider, Self::Frontend, Self::Extension];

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

/// A plugin that was added: where it is, and what it brings.
#[derive(Debug, Clone)]
pub struct Installed {
    pub name: String,
    /// The directory it was added from, or the address of its repository.
    pub source: String,
    pub dir: PathBuf,
    /// The tools of rumbo's the user agreed its extensions replace.
    pub agreed: Vec<String>,
    pub manifest: Manifest,
}

impl Installed {
    /// The program of a kind it brings called `name`, with its command as
    /// it is run where the plugin is, and the tools of rumbo's it replaces
    /// among those the user agreed to.
    pub fn program(&self, kind: Kind, name: &str) -> Option<Brought> {
        let (_, program) = self
            .manifest
            .programs(kind)
            .find(|(brought, _)| *brought == name)?;

        let mut program = program.clone();

        program.command = self.placed(&program.command);

        if let Some(replaces) = &mut program.replaces {
            replaces.retain(|tool| self.agreed.contains(tool));
        }

        Some(program)
    }

    /// A command of its manifest, as it is run where the plugin is.
    pub fn placed(&self, command: &[String]) -> Vec<String> {
        let here = self.dir.display().to_string();

        command
            .iter()
            .map(|word| word.replace(PLUGIN, &here))
            .collect()
    }

    /// Where its skills are, whether it has any or not.
    pub fn skills(&self) -> PathBuf {
        self.dir.join(SKILLS)
    }
}

/// The plugins that were added, by name. One that cannot be read, or that
/// comes to bring what one before it does, fails all of it: what it brings
/// would otherwise be gone without a word.
pub fn installed(config: &Config, home: &Home) -> Result<Vec<Installed>, Error> {
    let mut plugins: Vec<Installed> = Vec::new();

    for (name, added) in &config.plugins {
        let added = added.clone().unwrap_or_default();
        let dir = dir(home, name, added.source.as_deref());

        let manifest = Manifest::read(&dir)
            .and_then(|manifest| manifest.beside(&plugins).map(|()| manifest))
            .map_err(|why| {
                Error::said(format!(
                    "the plugin {name}, in {}: {why}; rumbo plugin rm {name} takes it out",
                    dir.display()
                ))
            })?;

        plugins.push(Installed {
            name: name.clone(),
            source: added.source.unwrap_or_default(),
            dir,
            agreed: added.replaces.unwrap_or_default(),
            manifest,
        });
    }

    Ok(plugins)
}

/// The program of a kind called `name` that a plugin brings, after the name
/// of the plugin.
pub fn brought(
    config: &Config,
    home: &Home,
    kind: Kind,
    name: &str,
) -> Result<Option<(String, Brought)>, Error> {
    let found = installed(config, home)?
        .into_iter()
        .find_map(|plugin| Some((plugin.program(kind, name)?, plugin.name)));

    Ok(found.map(|(program, plugin)| (plugin, program)))
}

/// The names of the programs of a kind the plugins bring.
pub fn names(config: &Config, home: &Home, kind: Kind) -> Result<BTreeSet<String>, Error> {
    Ok(installed(config, home)?
        .iter()
        .flat_map(|plugin| plugin.manifest.programs(kind))
        .map(|(name, _)| name.clone())
        .collect())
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

/// Where a plugin is: the directory it was added from, or the copy of its
/// repository rumbo keeps.
pub fn dir(home: &Home, name: &str, source: Option<&str>) -> PathBuf {
    match source {
        Some(source) if !remote(source) => PathBuf::from(source),
        _ => copies(home).join(name),
    }
}

/// Where the copies of the repositories are kept.
pub fn copies(home: &Home) -> PathBuf {
    home.data.join("plugins")
}

/// Whether a source is the address of a Git repository, and not a
/// directory.
pub fn remote(source: &str) -> bool {
    source.contains("://") || source.starts_with("git@")
}
