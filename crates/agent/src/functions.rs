//! The functions of the host: what a person can ask of the harness itself,
//! whatever the provider. They are described to the front end when the
//! connection opens, as a provider describes its own.

use std::sync::atomic::Ordering;

use rumbo_frontend::{HostResult, Item};
use rumbo_provider::{Choice, Function, Listing};
use rumbo_session::{Session, points, summarize};
use serde_json::{Map, Value};

use crate::harness::{Chosen, Harness};
use crate::options::{self, configured, over, plain};
use crate::source::Source;

const QUIT: &str = "quit";
const STATUS: &str = "status";
const BRANCH: &str = "branch";
const BRANCH_POINTS: &str = "branch-points";
const RENAME: &str = "rename";
const USE: &str = "use";
const SESSION_SET: &str = "session-set";
const SESSION_VALUES: &str = "session-values";
const PROVIDERS: &str = "providers";
const PROVIDER_MODELS: &str = "provider-models";

/// What a function acts on: rumbo itself, the session, or the providers.
const SYSTEM: &str = "system";
const SESSION: &str = "session";
const PROVIDER: &str = "provider";

/// How much of a message of the person's a list of them shows.
const LINE_CHARS: usize = 160;

/// Whether the function `name` asks a provider, which can take long.
pub(crate) fn slow(name: &str) -> bool {
    matches!(name, SESSION_SET | SESSION_VALUES | PROVIDER_MODELS)
}

/// The functions, in the order they are shown.
pub(crate) fn offered() -> Vec<Function> {
    let function = |name: &str, group: &str, description: &str| Function {
        name: name.to_string(),
        description: description.to_string(),
        group: group.to_string(),
        ..Function::default()
    };

    vec![
        function(
            QUIT,
            SYSTEM,
            "Stop the provider and exit; a run in progress is cancelled",
        ),
        function(
            STATUS,
            SESSION,
            "Show the session, the model, and what the conversation has cost",
        ),
        Function {
            params: vec![Choice {
                values: BRANCH_POINTS.to_string(),
                optional: true,
                ..text(
                    "point",
                    "the number of one of your messages, which the branch starts before; \
                     without it, it starts from now",
                )
            }],
            ..function(
                BRANCH,
                SESSION,
                "Make a new session that starts from this one, as it is or as it was before one \
                 of your messages, for another rumbo to go on in; this one stays as it is, and \
                 so do the files",
            )
        },
        Function {
            lists: true,
            ..function(
                BRANCH_POINTS,
                SESSION,
                "List your messages in this session, which a branch can start before",
            )
        },
        Function {
            params: vec![text("title", "")],
            ..function(RENAME, SESSION, "Give this session a title of your own")
        },
        Function {
            params: vec![
                Choice {
                    values: PROVIDERS.to_string(),
                    ..text("provider", "")
                },
                Choice {
                    values: PROVIDER_MODELS.to_string(),
                    ..text("model", "a model of that provider")
                },
            ],
            ..function(
                USE,
                SESSION,
                "Change the provider and the model of this session for the tasks that follow",
            )
        },
        Function {
            params: vec![Choice {
                values: SESSION_VALUES.to_string(),
                ..text(
                    "change",
                    "name=value; an empty value, as in name=, gives it back to the provider's",
                )
            }],
            ..function(
                SESSION_SET,
                SESSION,
                "Choose a value of one of the provider's options for this session, which keeps \
                 it over the provider's own",
            )
        },
        Function {
            lists: true,
            ..function(
                SESSION_VALUES,
                SESSION,
                "List the changes session-set takes",
            )
        },
        function(
            PROVIDERS,
            PROVIDER,
            "List the providers there are, those plugins bring and those registered",
        ),
        Function {
            params: vec![Choice {
                values: PROVIDERS.to_string(),
                optional: true,
                ..text("provider", "without it, the session's")
            }],
            ..function(
                PROVIDER_MODELS,
                PROVIDER,
                "List the models a provider offers, asking it",
            )
        },
    ]
}

/// A parameter that takes text.
fn text(name: &str, description: &str) -> Choice {
    Choice {
        name: name.to_string(),
        kind: "string".to_string(),
        description: description.to_string(),
        ..Choice::default()
    }
}

/// What a function was given: text values by the name of the parameter.
struct Given(Map<String, Value>);

impl Given {
    /// Reads what `function` was given, which has to be what it takes.
    fn read(function: &Function, params: Option<Value>) -> Result<Self, String> {
        let name = &function.name;

        let given = match params {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(given)) if given.values().all(Value::is_string) => given,
            Some(_) => {
                return Err(format!(
                    "the parameters of {name} are an object of text values"
                ));
            }
        };

        let given = Self(given);

        for param in &function.params {
            if !param.optional && given.get(&param.name).is_none() {
                return Err(format!("{name} needs {}", param.name));
            }
        }

        Ok(given)
    }

    /// The value of a parameter, unless it was left out or is empty.
    fn get(&self, name: &str) -> Option<&str> {
        self.0
            .get(name)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    }

    /// The value of a parameter that is there, since it was asked for.
    fn needed(&self, name: &str) -> &str {
        self.get(name).unwrap_or_default()
    }
}

/// What a function answers: words for the person, and what it lists.
#[derive(Default)]
struct Answer {
    text: String,
    values: Vec<Item>,
}

impl From<String> for Answer {
    fn from(text: String) -> Self {
        Self {
            text,
            ..Self::default()
        }
    }
}

impl From<Vec<Item>> for Answer {
    fn from(values: Vec<Item>) -> Self {
        Self {
            values,
            ..Self::default()
        }
    }
}

impl Harness {
    /// Calls the function `name`. Every answer says what the front end is
    /// attached to afterwards, since the call may have changed it.
    pub(crate) async fn call(
        &self,
        name: &str,
        params: Option<Value>,
    ) -> Result<HostResult, String> {
        let unknown = || format!("the host has no function {name}");

        let function = offered()
            .into_iter()
            .find(|known| known.name == name)
            .ok_or_else(unknown)?;

        let given = Given::read(&function, params)?;

        let answer = match name {
            QUIT => {
                self.handle.stop();

                "bye".to_string().into()
            }

            STATUS => self.status()?.into(),
            BRANCH => self.branch(given.get("point"))?,
            BRANCH_POINTS => self.branch_points()?,
            RENAME => self.rename(given.needed("title"))?.into(),

            USE => self
                .change_provider(given.needed("provider"), given.needed("model"))?
                .into(),

            SESSION_SET => self.session_set(given.needed("change")).await?.into(),
            SESSION_VALUES => self.session_values().await?,
            PROVIDERS => self.list_providers()?,
            PROVIDER_MODELS => self.provider_models(given.get("provider")).await?,
            _ => return Err(unknown()),
        };

        Ok(HostResult {
            text: answer.text,
            values: answer.values,
            state: self.state(),
        })
    }

    fn status(&self) -> Result<String, String> {
        let (session, chosen) = {
            let now = self.now();

            (now.session.clone(), now.chosen.clone())
        };

        let model = match chosen.model.as_str() {
            "" => "none chosen",
            model => model,
        };

        let options = chosen
            .options
            .as_ref()
            .map_or_else(|| "none".to_string(), Value::to_string);

        let mut lines = vec![
            format!("provider: {}", chosen.provider),
            format!("model: {model}"),
            format!("options chosen in the session: {options}"),
        ];

        // Only the names of what is configured: a value can be a secret.
        if let Some(Value::Object(config)) = self.providers.set(&chosen.provider)?.config {
            let names: Vec<&str> = config.keys().map(String::as_str).collect();

            lines.push(format!(
                "set in the configuration of {}: {}",
                chosen.provider,
                names.join(", ")
            ));
        }

        lines.push(format!("directory: {}", self.dir.display()));

        match session {
            Some(session) => self.tell(&session, &mut lines)?,
            None => lines.push("session: none yet; the next task starts one".to_string()),
        }

        Ok(lines.join("\n"))
    }

    /// Says what a session holds: its context, what it has cost, and how
    /// its last run stands.
    fn tell(&self, session: &Session, lines: &mut Vec<String>) -> Result<(), String> {
        let info = session.info();
        let entries = session.entries().map_err(words)?;
        let state = rumbo_session::build(&entries);
        let summary = summarize(&entries);
        let spent = summary.spent;

        lines.push(format!("session: {} ({})", info.id, info.title));

        if let (Some(parent), Some(up_to)) = (info.parent, info.parent_seq) {
            lines.push(format!(
                "a branch of {parent}, which it copied up to its entry {up_to}"
            ));
        }

        lines.push(match state.window {
            Some(window) if window > 0 => format!(
                "context: {} tokens of {window}, {}%",
                state.tokens,
                state.tokens * 100 / window
            ),
            _ => format!("context: {} tokens", state.tokens),
        });

        // What went into the cache was sent, as the rest of the input was.
        let input = spent.input + spent.cache_write;

        lines.push(format!(
            "spent: {} requests, {input} input tokens, {} read from cache, {} output",
            summary.requests, spent.cache_read, spent.output
        ));

        // A share that drops says something broke the stable start of the
        // requests.
        if let Some(share) = (spent.cache_read * 100).checked_div(input + spent.cache_read) {
            lines.push(format!("from the cache: {share}% of all input"));
        }

        if self.working.load(Ordering::Acquire) {
            lines.push("a run is in progress".to_string());
        } else if state.unfinished {
            lines.push("the last run did not finish, and can be resumed".to_string());
        }

        Ok(())
    }

    /// Makes a branch of the session, as it is or as it was before one of
    /// the person's messages, named by its number. The harness stays in its
    /// session, and answers with the branch, for another to go on in.
    fn branch(&self, point: Option<&str>) -> Result<Answer, String> {
        let Some(session) = self.now().session.clone() else {
            return Err("there is no session to branch yet".to_string());
        };

        let id = session.info().id;
        let entries = session.entries().map_err(words)?;

        let Some(point) = point else {
            // What a run records while it works is no place to start from.
            if self.working.load(Ordering::Acquire) {
                return Err(
                    "a run is in progress; branch from before one of your messages, or once it ends"
                        .to_string(),
                );
            }

            let last = entries.last().map_or(0, |entry| entry.seq);
            let made = self.store.branch(&id, last).map_err(words)?;

            return Ok(Answer {
                text: format!(
                    "session {0} is a branch of this one as it is\ngo on in it with: rumbo -s {0}",
                    made.id
                ),
                values: vec![item(made.id, made.title, "")],
            });
        };

        let points = points(&entries);

        let before = point
            .parse::<usize>()
            .ok()
            .and_then(|number| points.get(number.checked_sub(1)?))
            .ok_or_else(|| {
                format!(
                    "there is no message {point} of yours in this session, which has {}",
                    points.len()
                )
            })?;

        let made = self.store.branch(&id, before.seq - 1).map_err(words)?;

        Ok(Answer {
            text: format!(
                "session {0} is a branch of this one from before your message {point}; the files \
                 are as they are now, not as they were then\ngo on in it with: rumbo -s {0}\n\
                 your message was:\n{1}",
                made.id, before.text
            ),
            values: vec![item(made.id, made.title, "")],
        })
    }

    fn branch_points(&self) -> Result<Answer, String> {
        let session = self.now().session.clone();

        let points = match session {
            Some(session) => points(&session.entries().map_err(words)?),
            None => Vec::new(),
        };

        if points.is_empty() {
            return Ok("this session has no messages yet".to_string().into());
        }

        let values: Vec<Item> = points
            .iter()
            .enumerate()
            .map(|(index, point)| item((index + 1).to_string(), first_line(&point.text), ""))
            .collect();

        Ok(values.into())
    }

    fn rename(&self, title: &str) -> Result<String, String> {
        let Some(session) = self.now().session.clone() else {
            return Err(
                "this session has no task yet: it takes its title from its first one, and can be \
                 renamed then"
                    .to_string(),
            );
        };

        // A title is one line.
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");

        if title.is_empty() {
            return Err("a title needs some text".to_string());
        }

        session.rename(&title).map_err(words)?;

        Ok(format!("session {} is now {title:?}", session.info().id))
    }

    /// Changes the provider and the model of the session, which keeps them.
    /// The conversation is the session's and not the provider's, so it goes
    /// on. A run in progress keeps what it started with.
    fn change_provider(&self, provider: &str, model: &str) -> Result<String, String> {
        // One that cannot be used is refused before anything changes.
        self.providers.set(provider)?;

        let mut now = self.now();

        // The options chosen are for the provider they were chosen for.
        let (options, dropped) = match now.chosen.options.clone() {
            options if provider == now.chosen.provider => (options, None),
            options => (None, options),
        };

        now.choose(Chosen {
            provider: provider.to_string(),
            model: model.to_string(),
            options,
        })?;

        let mut said = format!("this session now uses {provider}/{model}");

        if let Some(dropped) = dropped {
            said.push_str(&format!(
                "; the options chosen in it, {dropped}, were for another provider and are dropped"
            ));
        }

        if self.working.load(Ordering::Acquire) {
            said.push_str("; the run in progress keeps what it started with");
        }

        Ok(said)
    }

    /// Chooses a value of one of the provider's options for the session,
    /// which keeps it.
    async fn session_set(&self, change: &str) -> Result<String, String> {
        let Some((name, value)) = change.split_once('=').filter(|(name, _)| !name.is_empty())
        else {
            return Err(format!(
                "a change is name=value, such as effort=high, got {change:?}"
            ));
        };

        let (provider, source) = self.source(None)?;
        let offers = source.describe().await.map_err(words)?;
        let mut now = self.now();

        // The session could be changed while the provider was asked.
        if now.chosen.provider != provider {
            return Err(format!(
                "this session changed provider meanwhile, to {}; choose its options again",
                now.chosen.provider
            ));
        }

        // Over what is chosen now, not when this began: a front end sends
        // one change after another without waiting for each.
        let left = options::choose(
            &provider,
            &offers.options,
            now.chosen.options.as_ref(),
            &[(name.to_string(), value.to_string())],
        )?;

        let chosen = Chosen {
            options: left.options,
            ..now.chosen.clone()
        };

        now.choose(chosen)?;

        let applies = match now.session {
            Some(_) => "kept with this session; it applies to the tasks that start from now on",
            None => "kept for the session the next task starts",
        };

        Ok(format!("{}\n{applies}", left.said.join("\n")))
    }

    /// Lists the changes `session-set` takes: for each option the empty
    /// value of one that is chosen, which gives it back, and the values it
    /// takes, the one in force marked. An option that takes any value comes
    /// as its name, for the person to type the value.
    async fn session_values(&self) -> Result<Answer, String> {
        let (provider, source) = self.source(None)?;
        let chosen = self.now().chosen.options.clone();
        let offers = source.describe().await.map_err(words)?;
        let config = self.providers.set(&provider)?.config;

        let in_force = over(
            configured(config.as_ref(), &offers).as_ref(),
            chosen.as_ref(),
        );

        let mut values = Vec::new();

        for option in &offers.options {
            let name = &option.name;
            let is_chosen = chosen.as_ref().is_some_and(|all| all.get(name).is_some());
            let current = in_force.as_ref().and_then(|all| all.get(name)).map(plain);

            let takes = takes(&*source, option)
                .await
                .map_err(|error| format!("the values of {name}: {error}"))?;

            if takes.is_empty() {
                let mut about = option.description.clone();

                if is_chosen {
                    about = marked("empty gives it back", &about);
                }

                if let Some(current) = current {
                    about = marked(&format!("in force: {current}"), &about);
                }

                values.push(item(format!("{name}="), "", about));

                continue;
            }

            if is_chosen {
                let about = marked("empty: gives it back", &option.description);

                values.push(item(format!("{name}="), "", about));
            }

            for each in takes {
                let about = match &current {
                    Some(current) if *current == each.value => {
                        marked("in force", &each.description)
                    }
                    _ => each.description,
                };

                values.push(item(format!("{name}={}", each.value), each.label, about));
            }
        }

        if values.is_empty() {
            return Ok(format!("{provider} takes no options").into());
        }

        Ok(values.into())
    }

    fn list_providers(&self) -> Result<Answer, String> {
        let values: Vec<Item> = self
            .providers
            .all()?
            .into_iter()
            .map(|(name, about)| item(name, "", about))
            .collect();

        Ok(values.into())
    }

    /// Lists the models of a provider, or of the session's, with the one
    /// the session uses and the one the provider starts with marked.
    async fn provider_models(&self, name: Option<&str>) -> Result<Answer, String> {
        let (name, source) = self.source(name)?;
        let set = self.providers.set(&name)?.model;
        let offers = source.describe().await.map_err(words)?;

        let models = match &offers.model {
            Some(model) => takes(&*source, model)
                .await
                .map_err(|error| format!("the models of {name}: {error}"))?,
            None => Vec::new(),
        };

        if models.is_empty() {
            return Ok(format!(
                "{name} does not list its models; give the one you want as it names it"
            )
            .into());
        }

        let chosen = self.now().chosen.clone();

        let values = models
            .into_iter()
            .map(|model| {
                let mut about = model.description;

                if model.value == set {
                    about = marked(&format!("the one {name} starts with"), &about);
                }

                if name == chosen.provider && model.value == chosen.model {
                    about = marked("in use in this session", &about);
                }

                item(model.value, model.label, about)
            })
            .collect();

        Ok(Answer {
            text: format!("the models {name} offers:"),
            values,
        })
    }
}

/// The values something takes: both for a boolean, the fixed ones, or those
/// its provider lists. What takes any value has none to list.
async fn takes(source: &dyn Source, choice: &Choice) -> Result<Vec<Listing>, String> {
    let fixed: Vec<&str> = match choice.kind.as_str() {
        "boolean" => vec!["true", "false"],
        _ => choice.accepted.iter().map(String::as_str).collect(),
    };

    if fixed.is_empty() && !choice.values.is_empty() {
        return source.list(&choice.values).await.map_err(words);
    }

    Ok(fixed
        .into_iter()
        .map(|value| Listing {
            value: value.to_string(),
            ..Listing::default()
        })
        .collect())
}

fn item(value: impl Into<String>, label: impl Into<String>, about: impl Into<String>) -> Item {
    Item {
        value: value.into(),
        label: label.into(),
        description: about.into(),
    }
}

/// A description with a mark before it. A mark does not go in the label,
/// which is the name a person knows a value by.
fn marked(mark: &str, about: &str) -> String {
    if about.is_empty() {
        return mark.to_string();
    }

    format!("{mark}; {about}")
}

/// The first line of a text, cut where it gets long.
fn first_line(text: &str) -> String {
    let line = text.trim().lines().next().unwrap_or_default();

    if line.chars().count() <= LINE_CHARS {
        return line.to_string();
    }

    let cut: String = line.chars().take(LINE_CHARS).collect();

    format!("{cut}...")
}

/// Why something was not done, in words for the person.
pub(crate) fn words(error: impl std::fmt::Display) -> String {
    error.to_string()
}
