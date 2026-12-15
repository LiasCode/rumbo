use std::path::PathBuf;
use std::sync::Arc;

use rumbo_agent::{CONFIG_FILE, Change, Configuration, Limits, Row, Section, Set, Source};
use rumbo_provider::{Diagnostics, Listing, Pool};
use serde_json::{Map, Value};

use crate::config::{Config, Text};
use crate::edit::{self, Edit};
use crate::error::Error;
use crate::home::Home;
use crate::plugins::{self, Kind};
use crate::programs::{self, Program};
use crate::system;

/// The section of the file the providers are in, and what it holds of each.
const PROVIDERS: &str = "providers";
const COMMAND: &str = "command";
const MODEL: &str = "model";
const CONFIG: &str = "config";

/// What the user chose, for the harness. The file is read each time, so
/// what is changed in it, by rumbo or by hand, applies from then on.
pub struct Chosen {
    pub home: Home,
}

impl Configuration for Chosen {
    /// Each is told by how it is started. One that cannot be is listed, too,
    /// with why.
    fn providers(&self) -> Result<Vec<(String, String)>, String> {
        let config = self.read()?;
        let names = programs::names(&config, &self.home, Kind::Provider).map_err(words)?;

        let told = names.into_iter().map(|name| {
            let about = match programs::provider(&config, &self.home, &name) {
                Ok(program) => started(&program),
                Err(error) => error.to_string(),
            };

            (name, about)
        });

        Ok(told.collect())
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
        let kept = |keys: &[&str], value: Option<Value>| {
            let keys = [&[PROVIDERS, name], keys].concat();

            match value {
                Some(value) => Edit::put(&keys, value),
                None => Edit::take(&keys),
            }
        };

        let edit = match change {
            Change::Register(command) => kept(&[COMMAND], Some(command.clone().into())),
            Change::Model(model) => kept(&[MODEL], model.clone().map(Value::from)),
            Change::Field(field, value) => kept(&[CONFIG, field], value.clone()),
        };

        edit::change(&self.home.config, |config| {
            if let Change::Register(_) = change {
                registrable(config, name)?;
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
                return Err(Error::said(match brought {
                    Some(plugin) => format!(
                        "the provider {name} comes with the {}, with nothing of yours to remove",
                        from_plugin(&plugin)
                    ),
                    None => format!("the provider {name} is not registered"),
                }));
            }

            said = match brought {
                Some(plugin) => format!(
                    "removed what was yours of the provider {name}, which is as the {} brings it \
                     again",
                    from_plugin(&plugin)
                ),

                None if system::starts_with(config, name) => format!(
                    "removed the provider {name}; a new session still starts with it, so choose \
                     another as default_provider"
                ),

                None => format!("removed the provider {name}"),
            };

            Ok(Edit::take(&[PROVIDERS, name]))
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
            section("plugins", plugins.collect()),
            section("files", kept),
        ];

        // There are providers and plugins only when the user added some.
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
        registrable(config, name)?;
    }

    let chosen = config
        .providers
        .entry(name.to_string())
        .or_default()
        .get_or_insert_default();

    match change {
        Change::Register(command) => chosen.command = Some(command.clone()),
        Change::Model(model) => chosen.model = model.clone().map(Text),

        Change::Field(field, value) => {
            let fields = chosen.config.get_or_insert_with(Map::new);

            match value {
                Some(value) => fields.insert(field.clone(), value.clone()),
                None => fields.shift_remove(field),
            };
        }
    }

    Ok(())
}

/// Checks that a provider can be registered as `name`. One that is already
/// in the file keeps what was chosen for it: it is taken out first.
fn registrable(config: &Config, name: &str) -> Result<(), Error> {
    if name.contains(|each: char| each == '/' || each.is_whitespace()) {
        return Err(Error::said("a name is one word without \"/\""));
    }

    if config.providers.contains_key(name) {
        return Err(Error::said(format!(
            "{CONFIG_FILE} already has a provider {name}; remove it first, or use another name"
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
