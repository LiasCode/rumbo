//! The settings of rumbo itself: which there are, what they take, and how
//! one is changed. What a session chooses for itself is kept with it, and
//! wins there.

use rumbo_agent::{CONFIG_FILE, CompactAt, Limits, Row};
use rumbo_provider::Listing;
use serde_json::Value;

use crate::config::{Config, System, Text};
use crate::edit::{self, Edit};
use crate::error::Error;
use crate::home::Home;
use crate::plugins::Kind;
use crate::programs;

const DEFAULT_PROVIDER: &str = "default_provider";
const FRONTEND: &str = "frontend";
const MAX_TURNS: &str = "max_turns";
const MAX_TOKENS: &str = "max_tokens";
const COMPACT_AT: &str = "compact_at";
const COMPUTER: &str = "computer";

/// The section of the file they are in.
const SECTION: &str = "system";

/// What a setting takes, and whether rumbo does anything with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Takes {
    /// The name of a program there is. rumbo reads it when it starts, and
    /// the others when a run starts.
    Program(Kind),
    Count,
    /// A share of something, such as `80%`.
    Share,
    /// What this rumbo does not do yet: the file can hold it, for the one
    /// written in Go.
    Unused,
}

struct Setting {
    name: &'static str,
    help: &'static str,
    /// What applies when it is not set.
    unset: &'static str,
    takes: Takes,
}

const SETTINGS: [Setting; 6] = [
    Setting {
        name: DEFAULT_PROVIDER,
        help: "provider a new session starts with, with the provider's model",
        unset: "-p chooses one",
        takes: Takes::Program(Kind::Provider),
    },
    Setting {
        name: FRONTEND,
        help: "front end to start",
        unset: "plain",
        takes: Takes::Program(Kind::Frontend),
    },
    Setting {
        name: MAX_TURNS,
        help: "model responses after which a run is stopped; 0 for no limit",
        unset: "no limit",
        takes: Takes::Count,
    },
    Setting {
        name: MAX_TOKENS,
        help: "output token limit per response; 0 for the provider's own",
        unset: "the provider's own limit",
        takes: Takes::Count,
    },
    Setting {
        name: COMPACT_AT,
        help: "share of the model's context at which the conversation is summarized, such as 80%; \
               0% for never; 150000 tokens when the provider does not say the context's size",
        unset: "80%",
        takes: Takes::Share,
    },
    Setting {
        name: COMPUTER,
        help: "whether the model has the computer tool",
        unset: "",
        takes: Takes::Unused,
    },
];

impl Setting {
    /// The setting called `name`, or why there is none.
    fn find(name: &str) -> Result<&'static Self, Error> {
        SETTINGS
            .iter()
            .find(|setting| setting.name == name)
            .ok_or_else(|| {
                let names: Vec<String> = SETTINGS
                    .iter()
                    .filter(|setting| setting.takes != Takes::Unused)
                    .map(|setting| format!("  {:<18}{}", setting.name, setting.help))
                    .collect();

                Error::said(format!(
                    "there is no system setting {name:?}; the system settings are:\n{}",
                    names.join("\n")
                ))
            })
    }

    /// What the file holds for it.
    fn set<'a>(&self, system: &'a System) -> Option<&'a str> {
        let set = match self.name {
            DEFAULT_PROVIDER => &system.default_provider,
            FRONTEND => &system.frontend,
            MAX_TURNS => &system.max_turns,
            MAX_TOKENS => &system.max_tokens,
            COMPACT_AT => &system.compact_at,
            _ => &system.computer,
        };

        set.as_ref().map(|Text(set)| set.as_str())
    }

    /// When a change to it takes effect.
    fn applies(&self) -> &'static str {
        match self.takes {
            Takes::Program(_) => "it applies from the next start of rumbo",
            _ => "it applies to the runs that start from now on",
        }
    }

    /// The value `written` for it as the file holds it, or why it takes no
    /// such value.
    fn value(&self, written: &str, config: &Config, home: &Home) -> Result<Value, Error> {
        match self.takes {
            Takes::Program(Kind::Provider) => {
                programs::provider(config, home, written)?;
            }

            Takes::Program(Kind::Frontend) => {
                programs::frontend(config, home, written)?;
            }

            Takes::Count => {
                let written = Some(&Text(written.to_string()));

                // Each is read as the number a run takes it for.
                return match self.name {
                    MAX_TOKENS => count::<u32>(self.name, written).map(Value::from),
                    _ => count::<usize>(self.name, written).map(Value::from),
                };
            }

            Takes::Share => {
                compact_at(Some(&Text(written.to_string())))?;
            }

            Takes::Unused => {
                return Err(Error::said(format!(
                    "this rumbo does not use {} yet, so it does not change it; {CONFIG_FILE} can \
                     hold it for one that does",
                    self.name
                )));
            }
        }

        Ok(Value::from(written))
    }
}

/// The limits a run has, as the settings say. Zero is the same as not set.
pub fn limits(system: &System) -> Result<Limits, Error> {
    Ok(Limits {
        max_tokens: Some(count(MAX_TOKENS, system.max_tokens.as_ref())?).filter(|most| *most > 0),
        max_turns: Some(count(MAX_TURNS, system.max_turns.as_ref())?).filter(|most| *most > 0),
        compact_at: compact_at(system.compact_at.as_ref())?,
    })
}

/// Reads when a conversation is summarized: a share of the model's context,
/// where `0%` is never.
fn compact_at(written: Option<&Text>) -> Result<CompactAt, Error> {
    let Some(Text(written)) = written else {
        return Ok(CompactAt::default());
    };

    let share = written
        .strip_suffix('%')
        .and_then(|share| share.parse::<u8>().ok())
        .filter(|share| *share <= 100);

    match share {
        Some(0) => Ok(CompactAt::Never),
        Some(share) => Ok(CompactAt::Share(share)),
        None => Err(Error::said(format!(
            "the setting {COMPACT_AT} must be a share of the model's context between 0% and 100%, \
             such as 80%, or 0% for never, got {written:?}"
        ))),
    }
}

/// Reads a setting that counts something, which is zero when it is not set.
fn count<T>(name: &str, written: Option<&Text>) -> Result<T, Error>
where
    T: std::str::FromStr + Default,
{
    let Some(Text(written)) = written else {
        return Ok(T::default());
    };

    written.parse().map_err(|_| {
        Error::said(format!(
            "the setting {name} must be a whole number, zero or more, got {written:?}"
        ))
    })
}

/// Changes the setting `name`, where an empty value gives it back to its
/// default, and says what it did. It is checked first: one that cannot be
/// used is not kept.
pub fn change(home: &Home, name: &str, value: &str) -> Result<String, Error> {
    let setting = Setting::find(name)?;
    let keys = [SECTION, name];

    edit::change(&home.config, |config| {
        if !value.is_empty() {
            return Ok(Edit::put(&keys, setting.value(value, config, home)?));
        }

        if setting.set(&config.system).is_none() {
            return Err(Error::said(format!(
                "{name} is not set in {CONFIG_FILE}, so there is nothing to give back"
            )));
        }

        Ok(Edit::take(&keys))
    })?;

    let applies = setting.applies();

    Ok(match value {
        "" if setting.takes == Takes::Unused => format!("{name}: taken out"),
        "" => format!(
            "{name}: given back to its default: {}; {applies}",
            setting.unset
        ),
        _ => format!("{name} = {value}; {applies}"),
    })
}

/// The changes there are to choose from, as `name=value`: the programs there
/// are for a setting that names one, and the name alone for one that takes
/// what is typed. One that is set comes first with its empty value, which
/// gives it back.
pub fn changes(config: &Config, home: &Home) -> Result<Vec<Listing>, Error> {
    let mut values = Vec::new();

    let listing = |value: String, description: String| Listing {
        value,
        description,
        ..Listing::default()
    };

    for setting in &SETTINGS {
        let Setting { name, help, .. } = setting;
        let set = setting.set(&config.system);
        let back = format!("empty: gives it back to its default: {}", setting.unset);

        match setting.takes {
            Takes::Program(kind) => {
                if set.is_some() {
                    values.push(listing(format!("{name}="), back));
                }

                for program in programs::names(config, home, kind)? {
                    let about = if set == Some(program.as_str()) {
                        format!("in force; {help}")
                    } else {
                        help.to_string()
                    };

                    values.push(listing(format!("{name}={program}"), about));
                }
            }

            Takes::Count | Takes::Share => {
                let about = match set {
                    Some(set) => format!("in force: {set}; {back}; {help}"),
                    None => help.to_string(),
                };

                values.push(listing(format!("{name}="), about));
            }

            Takes::Unused => {}
        }
    }

    Ok(values)
}

/// Whether a new session starts with the provider `name`.
pub fn starts_with(config: &Config, name: &str) -> bool {
    config
        .system
        .default_provider
        .as_ref()
        .is_some_and(|set| set.0 == name)
}

/// The settings as they apply. One this rumbo does nothing with is shown
/// only when it is set, saying so.
pub fn shown(system: &System) -> Vec<Row> {
    SETTINGS
        .iter()
        .filter_map(|setting| match (setting.set(system), setting.takes) {
            (Some(set), Takes::Unused) => Some(Row::new(
                setting.name,
                set,
                format!("{CONFIG_FILE}; this rumbo does not use it yet"),
            )),
            (None, Takes::Unused) => None,
            (Some(set), _) => Some(Row::new(setting.name, set, CONFIG_FILE)),
            (None, _) => Some(Row::new(setting.name, "(not set)", setting.unset)),
        })
        .collect()
}
