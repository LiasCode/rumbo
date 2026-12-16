use std::path::PathBuf;
use std::sync::Arc;

use rumbo_agent::{
    CONFIG_FILE, Change, Configuration, ExtensionChange, ExtensionSet, Limits, Row, Section, Set,
    Source,
};
use rumbo_provider::{Diagnostics, Listing, Pool};
use serde_json::{Map, Value};

use crate::config::{Config, Plugin, Text};
use crate::edit::{self, Edit};
use crate::error::Error;
use crate::home::Home;
use crate::plugins::{self, Kind};
use crate::programs::{self, Bringer, Program};
use crate::system;

/// What the file holds of a program.
const COMMAND: &str = "command";
const MODEL: &str = "model";
pub const REPLACES: &str = "replaces";
pub const CONFIG: &str = "config";

/// What the user chose, for the harness. The file is read each time, so
/// what is changed in it, by rumbo or by hand, applies from then on.
pub struct Chosen {
    pub home: Home,
    /// A plugin that is taken as added, by its name, to see that it works
    /// before it is.
    trying: Option<(String, Plugin)>,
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
            origin: program.bringer.map(|bringer| bringer.origin()),
        })
    }

    /// A provider is a process of its own, started when it is first needed.
    fn connect(
        &self,
        name: &str,
        changes: &[Change],
        diagnostics: Diagnostics,
    ) -> Result<Arc<dyn Source>, String> {
        let mut config = self.read()?;

        for change in changes {
            apply(&mut config, name, change).map_err(words)?;
        }

        let program = programs::provider(&config, &self.home, name).map_err(words)?;

        Ok(Arc::new(Pool::new(
            program.command,
            program.config,
            diagnostics,
        )))
    }

    fn keep(&self, name: &str, changes: &[Change]) -> Result<(), String> {
        let at = [Kind::Provider.section(), name];

        let edit = |change: &Change| match change {
            Change::Register { command, config } => {
                Edit::put(&at, registered(command, &[], config.as_ref()))
            }
            Change::Model(model) => kept(&at, &[MODEL], model.clone().map(Value::from)),
            Change::Field(field, value) => kept(&at, &[CONFIG, field], value.clone()),
        };

        edit::change(&self.home.config, |config| {
            if let [Change::Register { .. }] = changes {
                registrable(config, Kind::Provider, name)?;
            }

            Ok(changes.iter().map(edit).collect())
        })
        .map_err(words)
    }

    fn remove(&self, name: &str) -> Result<String, String> {
        self.take_out(Kind::Provider, name)
    }

    fn extensions(&self) -> Result<Vec<(String, String)>, String> {
        self.listed(Kind::Extension)
    }

    fn extension(&self, name: &str, changes: &[ExtensionChange]) -> Result<ExtensionSet, String> {
        let mut config = self.read()?;

        for change in changes {
            apply_to_extension(&mut config, name, change).map_err(words)?;
        }

        let program = programs::extension(&config, &self.home, name).map_err(words)?;
        let own = programs::own(&config, Kind::Extension, name).cloned();
        let own_replaces = programs::replaced(&config, name).unwrap_or_default();

        Ok(ExtensionSet {
            started: started(&program),
            own: own.map(Value::Object),
            own_replaces: own_replaces.to_vec(),
            origin: program.bringer.as_ref().map(Bringer::origin),
            program: rumbo_agent::Program {
                name: name.to_string(),
                command: program.command,
                config: program.config,
                replaces: program.replaces,
            },
        })
    }

    fn keep_extension(&self, name: &str, changes: &[ExtensionChange]) -> Result<(), String> {
        let at = [Kind::Extension.section(), name];

        let edit = |change: &ExtensionChange| match change {
            ExtensionChange::Register {
                command,
                config,
                replaces,
            } => Edit::put(&at, registered(command, replaces, config.as_ref())),

            ExtensionChange::Replaces(tools) => {
                let tools = Some(tools.clone()).filter(|tools| !tools.is_empty());

                kept(&at, &[REPLACES], tools.map(Value::from))
            }

            ExtensionChange::Field(field, value) => kept(&at, &[CONFIG, field], value.clone()),
        };

        edit::change(&self.home.config, |config| {
            if let [ExtensionChange::Register { .. }] = changes {
                registrable(config, Kind::Extension, name)?;
            }

            Ok(changes.iter().map(edit).collect())
        })
        .map_err(words)
    }

    fn remove_extension(&self, name: &str) -> Result<String, String> {
        self.take_out(Kind::Extension, name)
    }

    fn limits(&self) -> Result<Limits, String> {
        system::limits(&self.read()?.system).map_err(words)
    }

    fn skills(&self) -> Result<Vec<PathBuf>, String> {
        Ok(plugins::skills(&self.read()?, &self.home))
    }

    fn set(&self, name: &str, value: &str) -> Result<String, String> {
        system::change(&self.home, &[(name, value)]).map_err(words)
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
    pub fn new(home: Home) -> Self {
        Self { home, trying: None }
    }

    /// What the user chose, as it would be with one more plugin.
    pub fn with(home: Home, name: String, plugin: Plugin) -> Self {
        Self {
            home,
            trying: Some((name, plugin)),
        }
    }

    pub fn read(&self) -> Result<Config, String> {
        let mut config = Config::read(&self.home.config).map_err(words)?;

        if let Some((name, plugin)) = &self.trying {
            config.plugins.insert(name.clone(), Some(plugin.clone()));
        }

        Ok(config)
    }

    /// Takes out of the file what the user chose for the program of a kind
    /// called `name`, and says what that leaves.
    pub fn take_out(&self, kind: Kind, name: &str) -> Result<String, String> {
        let called = kind.called();
        let mut said = String::new();

        edit::change(&self.home.config, |config| {
            let bringer = programs::bringer(config, &self.home, kind, name)?;

            let bringer = bringer.map(|bringer| match bringer {
                Bringer::Rumbo => "rumbo".to_string(),
                Bringer::Plugin(plugin) => format!("the plugin {plugin}"),
            });

            if !programs::in_file(config, kind, name) {
                return Err(Error::said(match bringer {
                    Some(bringer) => format!(
                        "the {called} {name} comes with {bringer}, with nothing of yours to remove"
                    ),
                    None => format!("the {called} {name} is not registered"),
                }));
            }

            said = match bringer {
                Some(bringer) => format!(
                    "removed what was yours of the {called} {name}, which is as {bringer} brings \
                     it again"
                ),

                None => {
                    let left = match kind {
                        Kind::Extension => Some("its tools are gone from the next run"),
                        _ => system::left_with(config, kind, name),
                    };

                    let left = left.map(|left| format!("; {left}")).unwrap_or_default();

                    format!("removed the {called} {name}{left}")
                }
            };

            Ok(vec![Edit::take(&[kind.section(), name])])
        })
        .map_err(words)?;

        Ok(said)
    }

    /// The names of the programs of a kind, each with how it is started. One
    /// that cannot be is listed, too, with why.
    pub fn listed(&self, kind: Kind) -> Result<Vec<(String, String)>, String> {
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
            let origin = program.bringer.as_ref().map(Bringer::origin);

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
    if let Change::Register { .. } = change {
        registrable(config, Kind::Provider, name)?;
    }

    let chosen = config
        .providers
        .entry(name.to_string())
        .or_default()
        .get_or_insert_default();

    match change {
        Change::Register { command, config } => {
            chosen.command = Some(command.clone());
            chosen.config = config.as_ref().and_then(Value::as_object).cloned();
        }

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
        registrable(config, Kind::Extension, name)?;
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

/// A program as the file holds one the user registers.
pub fn registered(command: &[String], replaces: &[String], config: Option<&Value>) -> Value {
    let mut registered = Map::new();

    registered.insert(COMMAND.to_string(), command.into());

    if !replaces.is_empty() {
        registered.insert(REPLACES.to_string(), replaces.into());
    }

    if let Some(config) = config {
        registered.insert(CONFIG.to_string(), config.clone());
    }

    Value::Object(registered)
}

/// The change of the file that keeps `value` under `keys` of the program
/// at `at`, or takes out what is there.
pub fn kept(at: &[&str], keys: &[&str], value: Option<Value>) -> Edit {
    let keys = [at, keys].concat();

    match value {
        Some(value) => Edit::put(&keys, value),
        None => Edit::take(&keys),
    }
}

/// Checks that a program of a kind can be registered as `name`. One that is
/// already in the file keeps what was chosen for it: it is taken out first.
pub fn registrable(config: &Config, kind: Kind, name: &str) -> Result<(), Error> {
    if name.is_empty() || name.contains(|each: char| each == '/' || each.is_whitespace()) {
        return Err(Error::said("a name is one word without \"/\""));
    }

    // A front end names the commands of an extension after it.
    if kind == Kind::Extension && !plugins::is_name(name) {
        return Err(Error::said(format!(
            "an extension's name is lowercase letters, digits, _ and -, starting with a letter, \
             not {name:?}"
        )));
    }

    if programs::in_file(config, kind, name) {
        return Err(Error::said(format!(
            "{CONFIG_FILE} already has the {} {name}; remove it first, or use another name",
            kind.called()
        )));
    }

    Ok(())
}

/// How a program is started, in words.
pub fn started(program: &Program) -> String {
    let command = program.command.join(" ");

    match &program.bringer {
        Some(Bringer::Rumbo) => "built in".to_string(),
        Some(Bringer::Plugin(plugin)) => format!("{command}, from the plugin {plugin}"),
        None => command,
    }
}

fn words(error: Error) -> String {
    error.to_string()
}
