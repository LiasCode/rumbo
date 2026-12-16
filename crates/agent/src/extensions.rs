//! The extensions, as a person sees and changes them: which there are, what
//! each gives the model and them, and what is set for it. An extension does
//! not describe its settings, so a change is written as the person wrote it
//! and tried before it is kept. It is tried with all the others, since what
//! one declares cannot be what another does.

use std::sync::Arc;

use rumbo_core::ToolDef;
use rumbo_extension::{Extensions, Program};
use rumbo_frontend::{ExtensionOffer, Item, SOURCE_EXTENSION};
use rumbo_provider::Choice;
use serde_json::{Map, Value};

use crate::configuration::{CONFIG_FILE, ExtensionChange};
use crate::functions::{Answer, item, marked, words};
use crate::harness::{Busy, Harness};
use crate::options::{self, shown};
use crate::providers::{field, nothing_to_give_back};
use crate::table::table;

/// The tools of rumbo's an extension takes the place of. It is set as a
/// field of its configuration is, but it is the harness that reads it, not
/// the extension.
const REPLACES: &str = "replaces";

/// What an extension said it gives when it was tried.
struct Tried {
    tools: Vec<ToolDef>,
    sections: Vec<String>,
    /// Its functions, named as a front end offers them.
    commands: Vec<String>,
}

impl Harness {
    /// The extensions there are, as they are started.
    pub(crate) fn programs(&self) -> Result<Vec<Program>, String> {
        self.configuration
            .extensions()?
            .into_iter()
            .map(|(name, _)| Ok(self.configuration.extension(&name, None)?.program))
            .collect()
    }

    /// The functions of the extensions, which are started to say them, as a
    /// run starts them. When they do not all start the person is told why,
    /// and the rest of what there is to choose is told all the same.
    pub(crate) async fn extension_functions(&self) -> Vec<ExtensionOffer> {
        let starting = async {
            let programs = self.programs()?;
            let names: Vec<String> = programs.iter().map(|each| each.name.clone()).collect();

            // A run in progress goes on with those it started with.
            let started = if self.busy() == Some(Busy::Run) {
                self.extensions.start_missing(&programs).await
            } else {
                self.extensions.start(programs, self.own()).await.map(drop)
            };

            started.map(|()| names).map_err(words)
        };

        let names = match starting.await {
            Ok(names) => names,
            Err(why) => {
                self.handle.log(
                    SOURCE_EXTENSION,
                    &format!("extensions: their functions are not offered: {why}"),
                );

                return Vec::new();
            }
        };

        self.extensions
            .functions()
            .into_iter()
            .filter(|(name, _)| names.contains(name))
            .map(|(name, functions)| ExtensionOffer { name, functions })
            .collect()
    }

    pub(crate) fn list_extensions(&self) -> Result<Answer, String> {
        let values: Vec<Item> = self
            .configuration
            .extensions()?
            .into_iter()
            .map(|(name, about)| item(name, "", about))
            .collect();

        if values.is_empty() {
            return Ok(
                "there are no extensions yet; register one to give the model tools"
                    .to_string()
                    .into(),
            );
        }

        Ok(values.into())
    }

    /// Starts an extension with the others and says how it is started, what
    /// is set for it, and what it gives, with what declaring its tools adds
    /// to every request.
    pub(crate) async fn extension_show(&self, name: &str) -> Result<String, String> {
        let set = self.configuration.extension(name, None)?;
        let mut said = self.extension_tried(name, None).await?;
        let mut lines = vec![format!("{name}: {}", set.started)];

        match &set.program.config {
            Some(config) => lines.push(format!("configuration: {config}")),
            None => lines.push("configuration: (not set)".to_string()),
        }

        let mut list = |about: &str, names: &[String]| {
            if !names.is_empty() {
                lines.push(format!("{about}: {}", names.join(", ")));
            }
        };

        list("replaces rumbo's own", &set.program.replaces);

        list(
            "sections, told to the model when a run starts",
            &said.sections,
        );

        list("commands, in a front end", &said.commands);

        if said.tools.is_empty() {
            lines.push("it declares no tools".to_string());

            return Ok(lines.join("\n"));
        }

        said.tools.sort_by(|one, other| one.name.cmp(&other.name));

        let declared = serde_json::to_string(&said.tools).map_err(words)?;

        lines.push(format!(
            "tools, declared to the model in every request ({} bytes):",
            declared.len()
        ));

        let rows: Vec<[String; 2]> = said
            .tools
            .iter()
            .map(|tool| {
                let about = tool.description.trim().lines().next().unwrap_or_default();

                [format!("  {}", tool.name), about.to_string()]
            })
            .collect();

        lines.push(table(&rows));

        Ok(lines.join("\n"))
    }

    /// Changes a setting of an extension, once it started with the change.
    pub(crate) async fn extension_set(&self, name: &str, change: &str) -> Result<String, String> {
        let _one = self.setting.lock().await;

        let (setting, written) = options::change(change)?;
        let set = self.configuration.extension(name, None)?;

        let (change, said) = match (setting, written) {
            (REPLACES, "") if set.own_replaces.is_empty() => {
                return Err(format!(
                    "{name} replaces nothing in {CONFIG_FILE}, so there is nothing to give back"
                ));
            }

            (REPLACES, "") => (
                ExtensionChange::Replaces(Vec::new()),
                format!("{REPLACES}: taken out; rumbo's own tools are the model's again"),
            ),

            (REPLACES, written) => {
                let replaces = replacing(written);

                let said = format!(
                    "{REPLACES} = {}; they are in place of rumbo's own",
                    replaces.join(", ")
                );

                (ExtensionChange::Replaces(replaces), said)
            }

            (_, "") if field(set.own.as_ref(), setting).is_none() => {
                return Err(nothing_to_give_back(
                    name,
                    setting,
                    set.program.config.as_ref(),
                    set.origin.as_deref(),
                ));
            }

            (_, "") => (
                ExtensionChange::Field(setting.to_string(), None),
                format!("{setting}: given back to its default"),
            ),

            (_, written) => {
                let any = Choice {
                    name: setting.to_string(),
                    ..Choice::default()
                };

                let value = options::value(&any, written)?;
                let said = format!("{setting} = {}", shown(&value));

                (
                    ExtensionChange::Field(setting.to_string(), Some(value)),
                    said,
                )
            }
        };

        self.extension_tried(name, Some(&change))
            .await
            .map_err(|why| {
                format!("{name} did not start with that, so nothing was changed: {why}")
            })?;

        self.configuration.keep_extension(name, &change)?;

        Ok(format!(
            "{said}\nkept in {CONFIG_FILE}; it applies to the runs that start from now on"
        ))
    }

    /// Lists the changes `extension-set` takes for an extension: the fields
    /// set for it, and the tools it can replace. One not set yet is typed by
    /// its name, since an extension does not describe them.
    pub(crate) fn extension_values(&self, name: &str) -> Result<Answer, String> {
        let set = self.configuration.extension(name, None)?;

        let mut values: Vec<Item> = set
            .own
            .as_ref()
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(field, value)| {
                let about = format!("in force: {}; empty gives it back", shown(value));

                item(format!("{field}="), "", about)
            })
            .collect();

        let own: Vec<String> = self
            .own()
            .tools
            .iter()
            .map(|tool| tool.def().name)
            .collect();

        let mut about = format!(
            "the tools of rumbo's it takes the place of, separated by commas: {}",
            own.join(", ")
        );

        if !set.own_replaces.is_empty() {
            let mark = format!(
                "in force: {}; empty gives rumbo's back",
                set.own_replaces.join(",")
            );

            about = marked(&mark, &about);
        }

        values.push(item(format!("{REPLACES}="), "", about));

        Ok(values.into())
    }

    /// Registers an extension, once it started with the others, and says
    /// what it gives.
    pub(crate) async fn extension_add(
        &self,
        name: &str,
        command: &str,
        config: Option<&str>,
        replaces: &str,
    ) -> Result<String, String> {
        let _one = self.setting.lock().await;

        let config = config
            .map(|written| {
                serde_json::from_str::<Map<String, Value>>(written)
                    .map_err(|error| format!("its configuration is not a JSON object: {error}"))
            })
            .transpose()?;

        let replaces = replacing(replaces);

        let change = ExtensionChange::Register {
            command: command.split_whitespace().map(str::to_string).collect(),
            config: config
                .filter(|config| !config.is_empty())
                .map(Value::Object),
            replaces: replaces.clone(),
        };

        let said = self
            .extension_tried(name, Some(&change))
            .await
            .map_err(|why| format!("the extension {name} was not registered: {why}"))?;

        self.configuration.keep_extension(name, &change)?;

        Ok(format!(
            "added the extension {name}: {}",
            said.gives(&replaces)
        ))
    }

    /// Starts the extension `name`, as it would be with a change, with the
    /// others, in processes of their own, and stops them. It is the test
    /// that it starts, and that what it declares can be given to the model
    /// with what the rest declare.
    async fn extension_tried(
        &self,
        name: &str,
        change: Option<&ExtensionChange>,
    ) -> Result<Tried, String> {
        let mut programs = self.programs()?;

        programs.retain(|program| program.name != name);
        programs.push(self.configuration.extension(name, change)?.program);

        let handle = self.handle.clone();

        let trying = Extensions::new(
            Arc::new(move |name: &str, line: &str| {
                handle.log(SOURCE_EXTENSION, &format!("{name}: {line}"));
            }),
            str::to_string,
        );

        let started = trying.start(programs, self.own()).await.map(drop);
        let (tools, mut sections) = trying.declared(name);
        let functions = trying.functions();

        trying.close().await;
        started.map_err(words)?;
        sections.sort();

        let commands = functions
            .iter()
            .filter(|(extension, _)| extension == name)
            .flat_map(|(_, functions)| functions)
            .map(|function| format!("/{name}-{}", function.name))
            .collect();

        Ok(Tried {
            tools,
            sections,
            commands,
        })
    }
}

impl Tried {
    /// What the extension gives, in words, where `replaces` are the tools of
    /// rumbo's its own take the place of.
    fn gives(&self, replaces: &[String]) -> String {
        let mut tools: Vec<String> = self.tools.iter().map(|tool| tool.name.clone()).collect();

        tools.sort();

        let parts = [
            (
                &tools[..],
                "the runs that start from now on have its tools: ",
                "",
            ),
            (replaces, "its ", " is in place of rumbo's"),
            (&self.sections, "the model is told its sections: ", ""),
            (&self.commands, "a front end offers its commands: ", ""),
        ];

        let said: Vec<String> = parts
            .into_iter()
            .filter(|(names, ..)| !names.is_empty())
            .map(|(names, before, after)| format!("{before}{}{after}", names.join(", ")))
            .collect();

        if said.is_empty() {
            return "it declares nothing, so it gives nothing".to_string();
        }

        said.join("; ")
    }
}

/// The tools an extension replaces as a person writes them, separated by
/// commas.
fn replacing(written: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();

    for name in written.split(',').map(str::trim) {
        if !name.is_empty() && names.iter().all(|known| known != name) {
            names.push(name.to_string());
        }
    }

    names
}
