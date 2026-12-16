//! What is set for a provider, whatever session uses it, as a person sees
//! and changes it: its model, the fields of its configuration, and its
//! options. Only the provider knows which it has and what they take, so it
//! is started to say it, and a change is tried before it is kept.

use rumbo_frontend::Item;
use rumbo_provider::{Choice, Description, Listing};
use serde_json::{Map, Value};

use crate::configuration::{CONFIG_FILE, Change, Set};
use crate::functions::{Answer, UNSET, changes, item, marked, takes, words};
use crate::harness::{Chosen, Harness};
use crate::options::{self, nothing_to_give_back, shown};
use crate::setup::Setup;
use crate::source::Source;

/// The model a new session starts with. It is set as a field of the
/// configuration is, but it is the harness that reads it, not the provider.
const MODEL: &str = "model";

/// Where a value comes from, besides what brings the provider.
const FROM_SESSION: &str = "session";
const FROM_DEFAULT: &str = "default";

/// What a provider says of its settings once it started.
pub(crate) struct Known {
    offers: Description,
    /// Its configuration, with its own default for every field.
    in_force: Option<Value>,
}

impl Setup {
    /// Starts a provider and says the value of each of its settings that
    /// applies and where it comes from, and what else it offers.
    pub async fn provider_show(&self, name: &str) -> Result<String, String> {
        self.provider_shown(name, None).await
    }

    /// Says what [`Setup::provider_show`] does, with what a session that
    /// uses the provider chose over the rest.
    pub(crate) async fn provider_shown(
        &self,
        name: &str,
        session: Option<Chosen>,
    ) -> Result<String, String> {
        let set = self.configuration.provider(name)?;

        let Known { offers, in_force } = self.known(name, &[]).await?;

        let (model, from) = match &session {
            Some(chosen) if !chosen.model.is_empty() => (chosen.model.as_str(), FROM_SESSION),
            _ if !set.model.is_empty() => (set.model.as_str(), CONFIG_FILE),
            _ => (UNSET, ""),
        };

        let mut lines = vec![
            format!("{name}: {}", set.started),
            setting(
                MODEL,
                model,
                from,
                &format!(
                    "the model; the one set for {name} is what a new session that uses it starts \
                     with"
                ),
                &[],
            ),
        ];

        let layers = Layers {
            set: &set,
            in_force,
        };

        for field in &offers.fields {
            let (value, from) = layers.of(field);

            lines.push(setting(
                &field.name,
                &value,
                &from,
                &field.description,
                &field.accepted,
            ));
        }

        for name_of_other in layers.undescribed(&offers) {
            let (value, from) = layers.of(&Choice {
                name: name_of_other.clone(),
                ..Choice::default()
            });

            let about = match field(layers.in_force.as_ref(), &name_of_other) {
                Some(_) => String::new(),
                None => format!("{name} says nothing of it, and may not read it"),
            };

            lines.push(setting(&name_of_other, &value, &from, &about, &[]));
        }

        let chosen = session.and_then(|chosen| chosen.options);

        for option in &offers.options {
            let (value, from) = match field(chosen.as_ref(), &option.name) {
                Some(value) => (shown(value), FROM_SESSION.to_string()),
                None => layers.of(option),
            };

            let about = format!(
                "an option, which a session can choose for itself. {}",
                option.description
            );

            lines.push(setting(
                &option.name,
                &value,
                &from,
                about.trim_end(),
                &option.accepted,
            ));
        }

        if !offers.functions.is_empty() {
            lines.push("\nfunctions:".to_string());
        }

        for function in &offers.functions {
            lines.push(format!("    {}: {}", function.name, function.description));
        }

        Ok(lines.join("\n"))
    }

    /// Changes settings of a provider, each change written `name=value`,
    /// where an empty value gives one back to its default. The provider is
    /// started first, for what it says of its settings, and then with the
    /// changes, which is the test that it takes them: when it does not,
    /// none is kept.
    pub async fn provider_set(&self, name: &str, written: &[String]) -> Result<String, String> {
        let _one = self.changing.lock().await;

        let asked = options::changes(written)?;
        let set = self.configuration.provider(name)?;

        // One that does not start as it is says nothing, and any setting is
        // taken, as it is written: it may be what makes it start.
        let known = if asked.iter().any(|(setting, _)| *setting != MODEL) {
            self.known(name, &[]).await.ok()
        } else {
            None
        };

        let (changes, said): (Vec<Change>, Vec<String>) = asked
            .into_iter()
            .map(|(setting, written)| change(name, &set, known.as_ref(), setting, written))
            .collect::<Result<_, _>>()?;

        // The model is not the provider's to read when it starts.
        if !changes
            .iter()
            .all(|change| matches!(change, Change::Model(_)))
        {
            self.known(name, &changes).await.map_err(|why| {
                format!("{name} did not start with that, so nothing was changed: {why}")
            })?;
        }

        self.configuration.keep(name, &changes)?;

        Ok(format!(
            "{}\nkept in {CONFIG_FILE}; it applies to the runs that start from now on",
            said.join("\n")
        ))
    }

    /// The models a provider offers, asking it. There are none when it does
    /// not list them.
    pub async fn provider_models(&self, name: &str) -> Result<Vec<Listing>, String> {
        let source = self
            .configuration
            .connect(name, &[], self.provider_says.clone())?;

        let listed = models(name, &*source).await;

        source.close().await;

        listed
    }

    /// Registers a provider, once it was started, which is the test that it
    /// works. Its configuration is an object.
    pub async fn provider_add(
        &self,
        name: &str,
        command: Vec<String>,
        config: Option<Value>,
    ) -> Result<String, String> {
        let _one = self.changing.lock().await;

        let changes = [Change::Register { command, config }];

        self.known(name, &changes)
            .await
            .map_err(|why| format!("the provider {name} was not registered: {why}"))?;

        self.configuration.keep(name, &changes)?;

        Ok(format!(
            "registered the provider {name}, which started; showing it says its settings and \
             what it offers"
        ))
    }

    /// Starts a provider as it would be with `changes`, for what it says of
    /// its settings, and stops it. It is a process of its own, and not one
    /// at work, which may have started with what was set before.
    pub(crate) async fn known(&self, name: &str, changes: &[Change]) -> Result<Known, String> {
        let source = self
            .configuration
            .connect(name, changes, self.provider_says.clone())?;

        let described = source.describe().await;
        let in_force = source.in_force();

        source.close().await;

        Ok(Known {
            offers: described.map_err(words)?,
            in_force,
        })
    }
}

/// Reads a change of the setting `setting` of a provider for which `set` is
/// set, with what it did in words.
fn change(
    name: &str,
    set: &Set,
    known: Option<&Known>,
    setting: &str,
    written: &str,
) -> Result<(Change, String), String> {
    Ok(match (setting, written) {
        (MODEL, "") if set.model.is_empty() => {
            return Err(format!(
                "{name} has no model set in {CONFIG_FILE}, so there is nothing to give back"
            ));
        }

        (MODEL, "") => (
            Change::Model(None),
            format!("model: taken out; a new session that uses {name} has to be given one"),
        ),

        (MODEL, model) => (
            Change::Model(Some(model.to_string())),
            format!("model = {model}; a new session that uses {name} starts with it"),
        ),

        (_, "") if field(set.own.as_ref(), setting).is_none() => {
            return Err(nothing_to_give_back(
                name,
                setting,
                set.config.as_ref(),
                set.origin.as_deref(),
            ));
        }

        (_, "") => (
            Change::Field(setting.to_string(), None),
            format!("{setting}: given back to its default"),
        ),

        _ => {
            let value = match known {
                Some(known) => options::value(&known.setting(name, setting)?, written)?,
                None => options::undescribed(setting, written)?,
            };

            let said = format!("{setting} = {}", shown(&value));

            (Change::Field(setting.to_string(), Some(value)), said)
        }
    })
}

impl Known {
    /// What describes the setting `name`: the field or the option the
    /// provider describes, or else a field its configuration in force
    /// holds, by the value it has.
    fn setting(&self, provider: &str, name: &str) -> Result<Choice, String> {
        let Self { offers, in_force } = self;

        if let Some(described) = settings(offers).find(|known| known.name == name) {
            return Ok(described.clone());
        }

        if let Some(value) = field(in_force.as_ref(), name) {
            let kind = match value {
                Value::Bool(_) => "boolean",
                Value::Number(_) => "number",
                Value::String(_) => "string",
                _ => "",
            };

            return Ok(Choice {
                name: name.to_string(),
                kind: kind.to_string(),
                ..Choice::default()
            });
        }

        let mut names = vec![MODEL.to_string()];

        names.extend(settings(offers).map(|known| known.name.clone()));
        names.extend(undescribed(offers, &[in_force.as_ref()]));

        Err(format!(
            "{provider} has no setting {name:?}; its settings are {}",
            names.join(", ")
        ))
    }
}

/// The models the provider `name` lists, of which there are none when it
/// does not.
pub(crate) async fn models(name: &str, source: &dyn Source) -> Result<Vec<Listing>, String> {
    match &source.describe().await.map_err(words)?.model {
        Some(model) => takes(source, model)
            .await
            .map_err(|error| format!("the models of {name}: {error}")),
        None => Ok(Vec::new()),
    }
}

impl Harness {
    /// Shows a provider, or the session's, with what the session chose over
    /// the rest when it is the one it uses.
    pub(crate) async fn provider_show(&self, name: Option<&str>) -> Result<String, String> {
        let chosen = self.now().chosen.clone();
        let name = name.unwrap_or(&chosen.provider).to_string();
        let session = Some(chosen).filter(|chosen| chosen.provider == name);

        self.setup.provider_shown(&name, session).await
    }

    pub(crate) async fn provider_set(&self, name: &str, change: &str) -> Result<String, String> {
        let said = self.setup.provider_set(name, &[change.to_string()]).await?;

        // A provider reads its configuration when it starts, so the next
        // run starts another. One at work ends what it is doing.
        self.now().forget(name);

        Ok(said)
    }

    /// Lists the changes `provider-set` takes for a provider: its models,
    /// and the values of the fields of its configuration and of its options,
    /// those set for it marked.
    pub(crate) async fn provider_values(&self, name: &str) -> Result<Answer, String> {
        let (_, source) = self.source(Some(name))?;
        let set = self.configuration.provider(name)?;
        let offers = source.describe().await.map_err(words)?;
        let mut values: Vec<Item> = Vec::new();

        if !set.model.is_empty() {
            values.push(item(format!("{MODEL}="), "", "empty: takes it out"));
        }

        // The models may need the provider to reach its server, which may
        // not answer; the other settings are listed all the same.
        let models = match &offers.model {
            Some(model) => takes(&*source, model).await.unwrap_or_default(),
            None => Vec::new(),
        };

        values.extend(models.into_iter().map(|model| {
            let about = if model.value == set.model {
                marked("in force", &model.description)
            } else {
                model.description
            };

            item(format!("{MODEL}={}", model.value), model.label, about)
        }));

        let settings: Vec<Choice> = [offers.fields, offers.options].concat();
        let own = set.own.as_ref();

        values.extend(changes(&*source, &settings, own, own).await?);

        Ok(values.into())
    }

    pub(crate) async fn provider_add(&self, name: &str, command: &str) -> Result<String, String> {
        let command = command.split_whitespace().map(str::to_string).collect();
        let said = self.setup.provider_add(name, command, None).await?;

        self.now().forget(name);

        Ok(said)
    }

    pub(crate) fn provider_remove(&self, name: &str) -> Result<String, String> {
        let mut now = self.now();

        if now.chosen.provider == name {
            return Err(format!(
                "{name} is the provider in use; change to another one first"
            ));
        }

        let said = self.configuration.remove(name)?;

        now.forget(name);

        Ok(said)
    }
}

/// What a value of a provider's configuration can come from, under what the
/// session chose.
struct Layers<'a> {
    set: &'a Set,
    /// What the provider said is in force, its own defaults included.
    in_force: Option<Value>,
}

impl Layers<'_> {
    /// The value of a setting, and where it comes from.
    fn of(&self, described: &Choice) -> (String, String) {
        let name = &described.name;

        if let Some(value) = field(self.set.own.as_ref(), name) {
            return (shown(value), CONFIG_FILE.to_string());
        }

        if let Some(value) = field(self.set.config.as_ref(), name) {
            return (shown(value), self.set.origin.clone().unwrap_or_default());
        }

        let default = field(self.in_force.as_ref(), name).or(described.default.as_ref());

        match default {
            Some(value) => (shown(value), FROM_DEFAULT.to_string()),
            None => (UNSET.to_string(), String::new()),
        }
    }

    /// The names that have a value and the provider does not describe.
    fn undescribed(&self, offers: &Description) -> Vec<String> {
        undescribed(offers, &[self.set.config.as_ref(), self.in_force.as_ref()])
    }
}

/// The fields and the options a provider describes.
fn settings(offers: &Description) -> impl Iterator<Item = &Choice> {
    offers.fields.iter().chain(&offers.options)
}

/// The names in any of `objects` that a provider does not describe, each
/// once and in order.
fn undescribed(offers: &Description, objects: &[Option<&Value>]) -> Vec<String> {
    let mut names: Vec<String> = objects
        .iter()
        .filter_map(|object| object.and_then(Value::as_object))
        .flat_map(Map::keys)
        .filter(|name| settings(offers).all(|known| known.name != **name))
        .cloned()
        .collect();

    names.sort();
    names.dedup();

    names
}

/// The value of a field of an object that may not be there.
pub(crate) fn field<'a>(object: Option<&'a Value>, name: &str) -> Option<&'a Value> {
    object?.get(name)
}

/// A setting as a person reads it: its value, where it comes from, and,
/// under them, what it is and the values it takes.
fn setting(name: &str, value: &str, from: &str, about: &str, accepted: &[String]) -> String {
    let mut said = format!("{name} = {value}");

    if !from.is_empty() {
        said.push_str(&format!("  ({from})"));
    }

    if !about.is_empty() {
        said.push_str(&format!("\n    {about}"));
    }

    if !accepted.is_empty() {
        said.push_str(&format!("\n    values: {}", accepted.join(", ")));
    }

    said
}
