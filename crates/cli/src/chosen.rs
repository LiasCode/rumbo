use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use rumbo_agent::{
    CONFIG_FILE, Change, Configuration, ExtensionChange, ExtensionSet, Limits, Row, Section, Set,
    Source,
};
use rumbo_provider::{Diagnostics, Listing, Pool};
use serde_json::{Map, Value};

use crate::config::{Config, Text};
use crate::edit::{self, Edit};
use crate::error::Error;
use crate::home::Home;
use crate::plugins::{self, Kind};
use crate::programs::{self, Program};
use crate::system;

/// The sections of the file the providers and the extensions are in, and
/// what they hold of each.
const PROVIDERS: &str = "providers";
const EXTENSIONS: &str = "extensions";
const COMMAND: &str = "command";
const MODEL: &str = "model";
const REPLACES: &str = "replaces";
const CONFIG: &str = "config";

/// What the user chose, for the harness. The file is read each time, so
/// what is changed in it, by rumbo or by hand, applies from then on.
pub struct Chosen {
    pub home: Home,
}

impl Configuration for Chosen {
    fn providers(&self) -> Result<Vec<(String, String)>, String> {
        self.listed(Kind::Provider)
    }

    fn provider(&self, name: &str) -> Result<Set, String> {
        let config = self.read()?;
        let program = programs::provider(&config, &self.home, name).map_err(words)?;

        let own = config
            .providers
            .get(name)
            .and_then(|chosen| chosen.as_ref()?.config.clone());

        Ok(Set {
            started: started(&program),
            model: program.model,
            config: program.config,
            own: own.map(Value::Object),
            origin: program.plugin.map(|plugin| from_plugin(&plugin)),
        })
    }

    /// A provider is a process of its own, started when it is first needed.
    fn connect(
        &self,
        name: &str,
        change: Option<&Change>,
        diagnostics: Diagnostics,
    ) -> Result<Arc<dyn Source>, String> {
        let mut config = self.read()?;

        if let Some(change) = change {
            apply(&mut config, name, change).map_err(words)?;
        }

        let program = programs::provider(&config, &self.home, name).map_err(words)?;

        Ok(Arc::new(Pool::new(
            program.command,
            program.config,
            diagnostics,
        )))
    }

    fn keep(&self, name: &str, change: &Change) -> Result<(), String> {
        let at = [PROVIDERS, name];

        let edit = match change {
            Change::Register(command) => kept(&at, &[COMMAND], Some(command.clone().into())),
            Change::Model(model) => kept(&at, &[MODEL], model.clone().map(Value::from)),
            Change::Field(field, value) => kept(&at, &[CONFIG, field], value.clone()),
        };

        edit::change(&self.home.config, |config| {
            if let Change::Register(_) = change {
                registrable(&config.providers, PROVIDER, name)?;
            }

            Ok(edit)
        })
        .map_err(words)
    }

    fn remove(&self, name: &str) -> Result<String, String> {
        let mut said = String::new();

        edit::change(&self.home.config, |config| {
            let brought = programs::bringer(config, &self.home, Kind::Provider, name)?;

            if !config.providers.contains_key(name) {
                return Err(nothing_to_remove(PROVIDER, name, brought));
            }

            let still = brought.is_none() && system::starts_with(config, name);

            said = removed(PROVIDER, name, brought);

            if still {
                said.push_str(
                    "; a new session still starts with it, so choose another as default_provider",
                );
            }

            Ok(Edit::take(&[PROVIDERS, name]))
        })
        .map_err(words)?;

        Ok(said)
    }

    fn extensions(&self) -> Result<Vec<(String, String)>, String> {
        self.listed(Kind::Extension)
    }

    fn extension(
        &self,
        name: &str,
        change: Option<&ExtensionChange>,
    ) -> Result<ExtensionSet, String> {
        let mut config = self.read()?;

        if let Some(change) = change {
            apply_to_extension(&mut config, name, change).map_err(words)?;
        }

        let program = programs::extension(&config, &self.home, name).map_err(words)?;
        let own = programs::own(&config, Kind::Extension, name).cloned();
        let own_replaces = programs::replaced(&config, name).unwrap_or_default();

        Ok(ExtensionSet {
            started: started(&program),
            own: own.map(Value::Object),
            own_replaces: own_replaces.to_vec(),
            origin: program.plugin.as_deref().map(from_plugin),
            program: rumbo_agent::Program {
                name: name.to_string(),
                command: program.command,
                config: program.config,
                replaces: program.replaces,
            },
        })
    }

    fn keep_extension(&self, name: &str, change: &ExtensionChange) -> Result<(), String> {
        let at = [EXTENSIONS, name];

        let edit = match change {
            ExtensionChange::Register {
                command,
                config,
                replaces,
            } => {
                let mut registered = Map::new();

                registered.insert(COMMAND.to_string(), command.clone().into());

                if !replaces.is_empty() {
                    registered.insert(REPLACES.to_string(), replaces.clone().into());
                }

                if let Some(config) = config {
                    registered.insert(CONFIG.to_string(), config.clone());
                }

                Edit::put(&at, Value::Object(registered))
            }

            ExtensionChange::Replaces(tools) => {
                let tools = Some(tools.clone()).filter(|tools| !tools.is_empty());

                kept(&at, &[REPLACES], tools.map(Value::from))
            }

            ExtensionChange::Field(field, value) => kept(&at, &[CONFIG, field], value.clone()),
        };

        edit::change(&self.home.config, |config| {
            if let ExtensionChange::Register { .. } = change {
                registrable(&config.extensions, EXTENSION, name)?;
            }

            Ok(edit)
        })
        .map_err(words)
    }

    fn remove_extension(&self, name: &str) -> Result<String, String> {
        let mut said = String::new();

        edit::change(&self.home.config, |config| {
            let brought = programs::bringer(config, &self.home, Kind::Extension, name)?;

            if !config.extensions.contains_key(name) {
                return Err(nothing_to_remove(EXTENSION, name, brought));
            }

            let gone = brought.is_none();

            said = removed(EXTENSION, name, brought);

            if gone {
                said.push_str("; its tools are gone from the next run");
            }

            Ok(Edit::take(&[EXTENSIONS, name]))
        })
        .map_err(words)?;

        Ok(said)
    }

    fn limits(&self) -> Result<Limits, String> {
        system::limits(&self.read()?.system).map_err(words)
    }

    fn skills(&self) -> Result<Vec<PathBuf>, String> {
        Ok(plugins::skills(&self.read()?, &self.home))
    }

    fn set(&self, name: &str, value: &str) -> Result<String, String> {
        system::change(&self.home, name, value).map_err(words)
    }

    fn settings(&self) -> Result<Vec<Listing>, String> {
        system::changes(&self.read()?, &self.home).map_err(words)
    }

    fn shown(&self) -> Result<Vec<Section>, String> {
        let config = self.read()?;

        let section = |title: &str, rows: Vec<Row>| Section {
            title: title.to_string(),
            rows,
        };

        let plugins = config.plugins.iter().map(|(name, added)| {
            let source = added.as_ref().and_then(|added| added.source.as_deref());

            Row::new(name, "", source.unwrap_or_default())
        });

        let kept = vec![
            Row::new("what is chosen", "", self.home.config.display().to_string()),
            Row::new(
                "sessions, plugins",
                "",
                self.home.data.display().to_string(),
            ),
        ];

        let sections = vec![
            section("system", system::shown(&config.system)),
            section("providers", self.programs(&config, Kind::Provider)?),
            section("front ends", self.programs(&config, Kind::Frontend)?),
            section("extensions", self.programs(&config, Kind::Extension)?),
            section("plugins", plugins.collect()),
            section("files", kept),
        ];

        // There are providers, extensions, and plugins only when the user
        // added some.
        Ok(sections
            .into_iter()
            .filter(|section| !section.rows.is_empty())
            .collect())
    }
}

impl Chosen {
    fn read(&self) -> Result<Config, String> {
        Config::read(&self.home.config).map_err(words)
    }

    /// The names of the programs of a kind, each with how it is started. One
    /// that cannot be is listed, too, with why.
    fn listed(&self, kind: Kind) -> Result<Vec<(String, String)>, String> {
        let config = self.read()?;
        let names = programs::names(&config, &self.home, kind).map_err(words)?;

        let told = names.into_iter().map(|name| {
            let about = match programs::program(&config, &self.home, kind, &name) {
                Ok(program) => started(&program),
                Err(error) => error.to_string(),
            };

            (name, about)
        });

        Ok(told.collect())
    }

    /// The programs of a kind there are, each with how it is started and
    /// what is set for it.
    fn programs(&self, config: &Config, kind: Kind) -> Result<Vec<Row>, String> {
        let mut rows = Vec::new();

        for name in programs::names(config, &self.home, kind).map_err(words)? {
            let (about, program) = match programs::program(config, &self.home, kind, &name) {
                Ok(program) => (started(&program), program),
                Err(error) => (error.to_string(), Program::default()),
            };

            rows.push(Row::new(&name, "", about));

            if !program.model.is_empty() {
                rows.push(Row::new(MODEL, program.model, CONFIG_FILE).nested());
            }

            let own = programs::own(config, kind, &name);
            let origin = program.plugin.as_deref().map(from_plugin);

            if !program.replaces.is_empty() {
                let from = match &origin {
                    Some(origin) if programs::replaced(config, &name).is_none() => origin,
                    _ => CONFIG_FILE,
                };

                rows.push(Row::new(REPLACES, program.replaces.join(", "), from).nested());
            }

            let Some(Value::Object(fields)) = program.config else {
                continue;
            };

            rows.extend(fields.iter().map(|(field, value)| {
                let from = match &origin {
                    Some(origin) if !own.is_some_and(|own| own.contains_key(field)) => origin,
                    _ => CONFIG_FILE,
                };

                Row::of(field, value, from).nested()
            }));
        }

        Ok(rows)
    }
}

/// Makes a change of a provider in what was read of the file.
fn apply(config: &mut Config, name: &str, change: &Change) -> Result<(), Error> {
    if let Change::Register(_) = change {
        registrable(&config.providers, PROVIDER, name)?;
    }

    let chosen = config
        .providers
        .entry(name.to_string())
        .or_default()
        .get_or_insert_default();

    match change {
        Change::Register(command) => chosen.command = Some(command.clone()),
        Change::Model(model) => chosen.model = model.clone().map(Text),

        Change::Field(field, value) => set(&mut chosen.config, field, value.as_ref()),
    }

    Ok(())
}

/// Makes a change of an extension in what was read of the file.
fn apply_to_extension(
    config: &mut Config,
    name: &str,
    change: &ExtensionChange,
) -> Result<(), Error> {
    if let ExtensionChange::Register { .. } = change {
        registrable(&config.extensions, EXTENSION, name)?;
    }

    let chosen = config
        .extensions
        .entry(name.to_string())
        .or_default()
        .get_or_insert_default();

    match change {
        ExtensionChange::Register {
            command,
            config,
            replaces,
        } => {
            chosen.command = Some(command.clone());
            chosen.config = config.as_ref().and_then(Value::as_object).cloned();
            chosen.replaces = Some(replaces.clone());
        }

        ExtensionChange::Replaces(tools) => chosen.replaces = Some(tools.clone()),
        ExtensionChange::Field(field, value) => set(&mut chosen.config, field, value.as_ref()),
    }

    Ok(())
}

/// Sets a field of a configuration, or takes it out.
fn set(config: &mut Option<Map<String, Value>>, field: &str, value: Option<&Value>) {
    let fields = config.get_or_insert_with(Map::new);

    match value {
        Some(value) => fields.insert(field.to_string(), value.clone()),
        None => fields.shift_remove(field),
    };
}

/// The change of the file that keeps `value` under `keys` of the program
/// at `at`, or takes out what is there.
fn kept(at: &[&str], keys: &[&str], value: Option<Value>) -> Edit {
    let keys = [at, keys].concat();

    match value {
        Some(value) => Edit::put(&keys, value),
        None => Edit::take(&keys),
    }
}

/// What a person calls each kind of program that can be registered.
const PROVIDER: &str = "provider";
const EXTENSION: &str = "extension";

/// Why nothing of the program `name` can be taken out of the file.
fn nothing_to_remove(called: &str, name: &str, brought: Option<String>) -> Error {
    Error::said(match brought {
        Some(plugin) => format!(
            "the {called} {name} comes with the {}, with nothing of yours to remove",
            from_plugin(&plugin)
        ),
        None => format!("the {called} {name} is not registered"),
    })
}

/// What taking the program `name` out of the file leaves.
fn removed(called: &str, name: &str, brought: Option<String>) -> String {
    match brought {
        Some(plugin) => format!(
            "removed what was yours of the {called} {name}, which is as the {} brings it again",
            from_plugin(&plugin)
        ),
        None => format!("removed the {called} {name}"),
    }
}

/// Checks that a program can be registered as `name` among those `there`.
/// One that is already in the file keeps what was chosen for it: it is
/// taken out first.
fn registrable<T>(there: &BTreeMap<String, T>, called: &str, name: &str) -> Result<(), Error> {
    if name.contains(|each: char| each == '/' || each.is_whitespace()) {
        return Err(Error::said("a name is one word without \"/\""));
    }

    // A front end names the commands of an extension after it.
    let letters = |each: char| {
        each.is_ascii_lowercase() || each.is_ascii_digit() || each == '_' || each == '-'
    };

    if called == EXTENSION
        && !(name.starts_with(|first: char| first.is_ascii_lowercase())
            && name.chars().all(letters))
    {
        return Err(Error::said(format!(
            "an extension's name is lowercase letters, digits, _ and -, starting with a letter, \
             not {name:?}"
        )));
    }

    if there.contains_key(name) {
        return Err(Error::said(format!(
            "{CONFIG_FILE} already has the {called} {name}; remove it first, or use another name"
        )));
    }

    Ok(())
}

/// How a program is started, in words.
fn started(program: &Program) -> String {
    let command = program.command.join(" ");

    match &program.plugin {
        Some(plugin) => format!("{command}, from the {}", from_plugin(plugin)),
        None if command.is_empty() => "built in".to_string(),
        None => command,
    }
}

fn from_plugin(name: &str) -> String {
    format!("plugin {name}")
}

fn words(error: Error) -> String {
    error.to_string()
}
