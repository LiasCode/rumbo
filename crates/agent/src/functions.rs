//! The functions of the host: what a person can ask of the harness itself,
//! whatever the provider. They are described to the front end when the
//! connection opens, as a provider describes its own.

use rumbo_frontend::{Host, HostResult, Item};
use rumbo_provider::{Choice, Function, Listing};
use rumbo_session::{Session, Stamp, points, summarize};
use serde_json::{Map, Value};

use crate::compaction::Summarizer;
use crate::configuration::{Row, Section, written};
use crate::harness::{Busy, Chosen, Harness, in_force};
use crate::options::{self, configured, over, plain};
use crate::processes;
use crate::providers::models;
use crate::skills;
use crate::source::Source;

const CONFIG: &str = "config";
const SYSTEM_SET: &str = "system-set";
const SYSTEM_VALUES: &str = "system-values";
const PROCESSES: &str = "processes";
const QUIT: &str = "quit";
const STATUS: &str = "status";
const SKILLS: &str = "skills";
const BRANCH: &str = "branch";
const BRANCH_POINTS: &str = "branch-points";
const COMPACT: &str = "compact";
const RENAME: &str = "rename";
const USE: &str = "use";
const SESSION_SET: &str = "session-set";
const SESSION_VALUES: &str = "session-values";
const PROVIDERS: &str = "providers";
const PROVIDER_MODELS: &str = "provider-models";
const PROVIDER_SHOW: &str = "provider-show";
const PROVIDER_SET: &str = "provider-set";
const PROVIDER_VALUES: &str = "provider-values";
const PROVIDER_ADD: &str = "provider-add";
const PROVIDER_RM: &str = "provider-rm";
const EXTENSIONS: &str = "extensions";
const EXTENSION_SHOW: &str = "extension-show";
const EXTENSION_SET: &str = "extension-set";
const EXTENSION_VALUES: &str = "extension-values";
const EXTENSION_ADD: &str = "extension-add";
pub(crate) const EXTENSION_RM: &str = "extension-rm";

/// What a function acts on: rumbo itself, the session, the providers, or the
/// extensions.
const SYSTEM: &str = "system";
const SESSION: &str = "session";
const PROVIDER: &str = "provider";
const EXTENSION: &str = "extension";

/// How much of a message of the person's a list of them shows.
const LINE_CHARS: usize = 160;

/// Whether the function `name` asks a provider, an extension, a model, or
/// the system, which can take long.
pub(crate) fn slow(name: &str) -> bool {
    matches!(
        name,
        PROCESSES
            | COMPACT
            | SESSION_SET
            | SESSION_VALUES
            | PROVIDER_MODELS
            | PROVIDER_SHOW
            | PROVIDER_SET
            | PROVIDER_VALUES
            | PROVIDER_ADD
            | EXTENSION_SHOW
            | EXTENSION_SET
            | EXTENSION_ADD
    )
}

/// The functions, in the order they are shown.
pub(crate) fn offered() -> Vec<Function> {
    let function = |name: &str, group: &str, description: &str| Function {
        name: name.to_string(),
        description: description.to_string(),
        group: group.to_string(),
        ..Function::default()
    };

    let provider = || Choice {
        values: PROVIDERS.to_string(),
        ..text("provider", "")
    };

    let sessions = || Choice {
        optional: true,
        description: "without it, the session's".to_string(),
        ..provider()
    };

    let extension = || Choice {
        values: EXTENSIONS.to_string(),
        ..text("extension", "")
    };

    let change = |values: &str| Choice {
        values: values.to_string(),
        ..text(
            "change",
            "name=value; an empty value, as in name=, gives it back to its default",
        )
    };

    vec![
        function(
            CONFIG,
            SYSTEM,
            "Show what is chosen and what applies here, this session first, each value with \
             where it comes from",
        ),
        Function {
            params: vec![change(SYSTEM_VALUES)],
            ..function(
                SYSTEM_SET,
                SYSTEM,
                "Change a setting of rumbo itself, the same for every session",
            )
        },
        Function {
            lists: true,
            ..function(SYSTEM_VALUES, SYSTEM, "List the changes system-set takes")
        },
        function(
            PROCESSES,
            SYSTEM,
            "Show this rumbo's processes, and the memory and processor time each uses",
        ),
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
        function(
            SKILLS,
            SESSION,
            "List the skills the model is told of here, and why one is left out",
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
                provider(),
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
            COMPACT,
            SESSION,
            "Replace the conversation with a summary now, before a long task or to free the \
             model's context",
        ),
        function(
            PROVIDERS,
            PROVIDER,
            "List the providers there are, those plugins bring and those registered",
        ),
        Function {
            params: vec![sessions()],
            ..function(
                PROVIDER_MODELS,
                PROVIDER,
                "List the models a provider offers, asking it",
            )
        },
        Function {
            params: vec![sessions()],
            ..function(
                PROVIDER_SHOW,
                PROVIDER,
                "Start a provider and show each of its settings, with where its value comes \
                 from, and what it offers",
            )
        },
        Function {
            params: vec![provider(), change(PROVIDER_VALUES)],
            ..function(
                PROVIDER_SET,
                PROVIDER,
                "Set a provider's model, a field of its configuration, or one of its options, \
                 which it is started to check",
            )
        },
        Function {
            params: vec![provider()],
            lists: true,
            ..function(
                PROVIDER_VALUES,
                PROVIDER,
                "List the changes provider-set takes",
            )
        },
        Function {
            params: vec![
                text("name", ""),
                text(
                    "command",
                    "the program and its arguments, separated by spaces",
                ),
            ],
            ..function(
                PROVIDER_ADD,
                PROVIDER,
                "Register a provider: a name and the command that starts it, which is started \
                 to see that it works",
            )
        },
        Function {
            params: vec![provider()],
            confirm: "This removes the provider's registration and its configuration. The \
                      program itself is not touched, and a provider a plugin brings stays, as \
                      the plugin has it."
                .to_string(),
            ..function(
                PROVIDER_RM,
                PROVIDER,
                "Remove a provider you registered, or what you set for one a plugin brings",
            )
        },
        function(
            EXTENSIONS,
            EXTENSION,
            "List the extensions there are, which give the model more tools: those plugins bring \
             and those registered",
        ),
        Function {
            params: vec![extension()],
            ..function(
                EXTENSION_SHOW,
                EXTENSION,
                "Start the extensions and show what one gives the model and you, and what its \
                 tools add to every request",
            )
        },
        Function {
            params: vec![extension(), change(EXTENSION_VALUES)],
            ..function(
                EXTENSION_SET,
                EXTENSION,
                "Set a field of an extension's configuration, or the tools of rumbo's it \
                 replaces, which it is started to check",
            )
        },
        Function {
            params: vec![extension()],
            lists: true,
            ..function(
                EXTENSION_VALUES,
                EXTENSION,
                "List the changes extension-set takes",
            )
        },
        Function {
            params: vec![
                text("name", ""),
                Choice {
                    optional: true,
                    ..text("config", "its configuration, as a JSON object")
                },
                Choice {
                    optional: true,
                    ..text(
                        "replaces",
                        "the tools of rumbo's it takes the place of, separated by commas",
                    )
                },
                text(
                    "command",
                    "the program and its arguments, separated by spaces",
                ),
            ],
            ..function(
                EXTENSION_ADD,
                EXTENSION,
                "Register an extension: a name and the command that starts it, which is started \
                 to see that it works",
            )
        },
        Function {
            params: vec![extension()],
            confirm: "This removes the extension's registration and its configuration. The \
                      program itself is not touched, and an extension a plugin brings stays, as \
                      the plugin has it."
                .to_string(),
            ..function(
                EXTENSION_RM,
                EXTENSION,
                "Remove an extension you registered, or what you set for one a plugin brings",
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
pub(crate) struct Answer {
    pub text: String,
    pub values: Vec<Item>,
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
            CONFIG => self.show_config()?.into(),
            SYSTEM_SET => self.system_set(given.needed("change"))?.into(),
            SYSTEM_VALUES => listed(self.configuration.settings()?).into(),

            PROCESSES => processes::written(&self.processes().await?).into(),

            QUIT => {
                self.handle.stop();

                "bye".to_string().into()
            }

            STATUS => self.status()?.into(),
            SKILLS => skills::find(&self.places()?.skills()).shown().into(),
            BRANCH => self.branch(given.get("point"))?,
            BRANCH_POINTS => self.branch_points()?,
            RENAME => self.rename(given.needed("title"))?.into(),

            USE => self
                .change_provider(given.needed("provider"), given.needed("model"))?
                .into(),

            SESSION_SET => self.session_set(given.needed("change")).await?.into(),
            SESSION_VALUES => self.session_values().await?,
            COMPACT => self.compact().await?.into(),
            PROVIDERS => self.list_providers()?,
            PROVIDER_MODELS => self.provider_models(given.get("provider")).await?,
            PROVIDER_SHOW => self.provider_show(given.get("provider")).await?.into(),

            PROVIDER_SET => self
                .provider_set(given.needed("provider"), given.needed("change"))
                .await?
                .into(),

            PROVIDER_VALUES => self.provider_values(given.needed("provider")).await?,

            PROVIDER_ADD => self
                .provider_add(given.needed("name"), given.needed("command"))
                .await?
                .into(),

            PROVIDER_RM => self.provider_remove(given.needed("provider"))?.into(),
            EXTENSIONS => self.list_extensions()?,

            EXTENSION_SHOW => self
                .setup
                .extension_show(given.needed("extension"))
                .await?
                .into(),

            EXTENSION_SET => self
                .setup
                .extension_set(
                    given.needed("extension"),
                    &[given.needed("change").to_string()],
                )
                .await?
                .into(),

            EXTENSION_VALUES => self.extension_values(given.needed("extension"))?,

            EXTENSION_ADD => {
                let command = given.needed("command").split_whitespace();

                let config = match given.get("config") {
                    Some(config) => options::configuration(config)?,
                    None => None,
                };

                self.setup
                    .extension_add(
                        given.needed("name"),
                        command.map(str::to_string).collect(),
                        config,
                        given.needed("replaces"),
                    )
                    .await?
                    .into()
            }

            EXTENSION_RM => self
                .configuration
                .remove_extension(given.needed("extension"))?
                .into(),

            _ => return Err(unknown()),
        };

        Ok(HostResult {
            text: answer.text,
            values: answer.values,
            state: self.state(),
        })
    }

    /// Shows what is chosen, what the session chose for itself first, since
    /// it wins there.
    fn show_config(&self) -> Result<String, String> {
        const FROM: &str = "session";

        let (session, chosen) = {
            let now = self.now();

            (now.session.clone(), now.chosen.clone())
        };

        let title = match session {
            Some(session) => format!("this session, {}", session.info().id),
            None => "this session, which is new".to_string(),
        };

        let model = match chosen.model.as_str() {
            "" => UNSET,
            model => model,
        };

        let mut rows = vec![
            Row::new("provider", chosen.provider, FROM),
            Row::new("model", model, FROM),
        ];

        if let Some(Value::Object(options)) = &chosen.options {
            rows.extend(
                options
                    .iter()
                    .map(|(name, value)| Row::of(name, value, FROM)),
            );
        }

        let mut sections = vec![Section { title, rows }];

        sections.extend(self.configuration.shown()?);

        Ok(format!(
            "{}\n\nwhat is not listed is the program's own default, which {PROVIDER_SHOW} says",
            written(&sections)
        ))
    }

    fn system_set(&self, change: &str) -> Result<String, String> {
        let (name, value) = options::change(change)?;

        self.configuration.set(name, value)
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
        if let Some(Value::Object(config)) = self.configuration.provider(&chosen.provider)?.config {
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

        let mut context = match state.window {
            Some(window) if window > 0 => format!(
                "context: {} tokens of {window}, {}%",
                state.tokens,
                state.tokens * 100 / window
            ),
            _ => format!("context: {} tokens", state.tokens),
        };

        if let Some(limit) = self.configuration.limits()?.compact_at.limit(state.window) {
            context.push_str(&format!("; summarized at {limit}"));
        }

        lines.push(context);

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

        if let Some(busy) = self.busy() {
            lines.push(format!("{busy} is in progress"));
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
            if let Some(busy) = self.busy() {
                return Err(format!(
                    "{busy} is in progress; branch from before one of your messages, or once it \
                     ends"
                ));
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

    /// Replaces the conversation with a summary, whatever its size. The
    /// session is busy meanwhile, so no run starts in it.
    async fn compact(&self) -> Result<String, String> {
        let (session, chosen) = {
            let now = self.now();

            (now.session.clone(), now.chosen.clone())
        };

        let Some(session) = session else {
            return Err("there is no session to compact yet".to_string());
        };

        if chosen.model.is_empty() {
            return Err("no model is chosen to write the summary; choose one with use".to_string());
        }

        let _working = self.occupy(Busy::Compaction).map_err(|busy| {
            format!("the session is busy with {busy}; compact it when that ends")
        })?;

        let limits = self.configuration.limits()?;
        let config = self.configuration.provider(&chosen.provider)?.config;
        let (_, provider) = self.source(Some(&chosen.provider))?;

        let options = in_force(&*provider, config.as_ref(), chosen.options)
            .await
            .map_err(words)?;

        let summarizer = Summarizer {
            teller: self.handle.teller(&session.info().id),
            session,
            provider,
            stamp: Stamp {
                provider: chosen.provider,
                model: chosen.model,
                options,
                max_tokens: limits.max_tokens,
            },
            compact_at: limits.compact_at,
        };

        let before = summarizer.now().await.map_err(words)?;

        Ok(format!(
            "the conversation, {before} tokens, was replaced by a summary"
        ))
    }

    fn rename(&self, title: &str) -> Result<String, String> {
        let Some(session) = self.now().session.clone() else {
            return Err(
                "this session has no task yet: it takes its title from its first one, and can be \
                 renamed then"
                    .to_string(),
            );
        };

        session.rename(title).map_err(words)?;

        let info = session.info();

        Ok(format!("session {} is now {:?}", info.id, info.title))
    }

    /// Changes the provider and the model of the session, which keeps them.
    /// The conversation is the session's and not the provider's, so it goes
    /// on. A run in progress keeps what it started with.
    fn change_provider(&self, provider: &str, model: &str) -> Result<String, String> {
        // One that cannot be used is refused before anything changes.
        self.configuration.provider(provider)?;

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

        if self.busy().is_some() {
            said.push_str("; the run in progress keeps what it started with");
        }

        Ok(said)
    }

    /// Chooses a value of one of the provider's options for the session,
    /// which keeps it.
    async fn session_set(&self, change: &str) -> Result<String, String> {
        let (name, value) = options::change(change)?;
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

    /// Lists the changes `session-set` takes.
    async fn session_values(&self) -> Result<Answer, String> {
        let (provider, source) = self.source(None)?;
        let chosen = self.now().chosen.options.clone();
        let offers = source.describe().await.map_err(words)?;
        let config = self.configuration.provider(&provider)?.config;

        let in_force = over(
            configured(config.as_ref(), &offers).as_ref(),
            chosen.as_ref(),
        );

        let values = changes(
            &*source,
            &offers.options,
            in_force.as_ref(),
            chosen.as_ref(),
        )
        .await?;

        if values.is_empty() {
            return Ok(format!("{provider} takes no options").into());
        }

        Ok(values.into())
    }

    fn list_providers(&self) -> Result<Answer, String> {
        let values: Vec<Item> = self
            .configuration
            .providers()?
            .into_iter()
            .map(|(name, about)| item(name, "", about))
            .collect();

        Ok(values.into())
    }

    /// Lists the models of a provider, or of the session's, with the one
    /// the session uses and the one the provider starts with marked.
    async fn provider_models(&self, name: Option<&str>) -> Result<Answer, String> {
        let (name, source) = self.source(name)?;
        let set = self.configuration.provider(&name)?.model;
        let models = models(&name, &*source).await?;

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

/// The changes `settings` take, as `name=value`: for each the empty value
/// of one that is chosen, which gives it back, and the values it takes, the
/// one in force marked. One that takes any value comes as its name, for the
/// person to type the value.
pub(crate) async fn changes(
    source: &dyn Source,
    settings: &[Choice],
    in_force: Option<&Value>,
    chosen: Option<&Value>,
) -> Result<Vec<Item>, String> {
    let mut values = Vec::new();

    for setting in settings {
        let name = &setting.name;
        let is_chosen = chosen.is_some_and(|all| all.get(name).is_some());
        let current = in_force.and_then(|all| all.get(name)).map(plain);

        let takes = takes(source, setting)
            .await
            .map_err(|error| format!("the values of {name}: {error}"))?;

        if takes.is_empty() {
            let mut about = setting.description.clone();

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
            let about = marked("empty: gives it back", &setting.description);

            values.push(item(format!("{name}="), "", about));
        }

        for each in takes {
            let about = match &current {
                Some(current) if *current == each.value => marked("in force", &each.description),
                _ => each.description,
            };

            values.push(item(format!("{name}={}", each.value), each.label, about));
        }
    }

    Ok(values)
}

/// The values something takes: both for a boolean, the fixed ones, or those
/// its provider lists. What takes any value has none to list.
pub(crate) async fn takes(source: &dyn Source, choice: &Choice) -> Result<Vec<Listing>, String> {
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

/// What is listed, as the front end is told it.
fn listed(values: Vec<Listing>) -> Vec<Item> {
    values
        .into_iter()
        .map(|each| item(each.value, each.label, each.description))
        .collect()
}

/// What a person is shown where a value is not set.
pub(crate) const UNSET: &str = "(not set)";

pub(crate) fn item(
    value: impl Into<String>,
    label: impl Into<String>,
    about: impl Into<String>,
) -> Item {
    Item {
        value: value.into(),
        label: label.into(),
        description: about.into(),
    }
}

/// A description with a mark before it. A mark does not go in the label,
/// which is the name a person knows a value by.
pub(crate) fn marked(mark: &str, about: &str) -> String {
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
