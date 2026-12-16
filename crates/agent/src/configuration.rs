use std::path::PathBuf;
use std::sync::Arc;

use rumbo_extension::Program;
use rumbo_provider::{Diagnostics, Listing};
use serde_json::Value;

use crate::options::shown;
use crate::source::Source;

/// The name of the file that holds what the user chose, as a person is told
/// where a value comes from and where a change is kept.
pub const CONFIG_FILE: &str = "config.yaml";

/// Why nothing changes where nothing is kept.
const NOTHING_KEPT: &str = "nothing is kept of what is chosen here";

/// What the user chose, whatever session uses it: the providers and the
/// extensions there are, with what is set for each, and the settings of
/// rumbo itself. It is asked
/// each time, so a change applies to what starts after it. Why something
/// cannot be done is said in words for the person.
///
/// What is not said here is that nothing is kept: there are no settings to
/// show, and none can be changed.
pub trait Configuration: Send + Sync {
    /// The names of the providers, each with what tells a person which one
    /// it is, in the order they are shown.
    fn providers(&self) -> Result<Vec<(String, String)>, String>;

    /// What is set for the provider `name`.
    fn provider(&self, name: &str) -> Result<Set, String>;

    /// The provider `name`, whose diagnostics go to `diagnostics`. With
    /// changes, it is the provider as it would be with them, to see that it
    /// works before they are kept. It does not have to start before
    /// something is asked of it.
    fn connect(
        &self,
        name: &str,
        changes: &[Change],
        diagnostics: Diagnostics,
    ) -> Result<Arc<dyn Source>, String>;

    /// Keeps changes of what is set for the provider `name`, all of them or
    /// none.
    fn keep(&self, _name: &str, _changes: &[Change]) -> Result<(), String> {
        Err(NOTHING_KEPT.to_string())
    }

    /// Takes out what the user chose for the provider `name`, and says what
    /// that leaves.
    fn remove(&self, _name: &str) -> Result<String, String> {
        Err(NOTHING_KEPT.to_string())
    }

    /// The names of the extensions, each with what tells a person which one
    /// it is, in the order they are shown.
    fn extensions(&self) -> Result<Vec<(String, String)>, String> {
        Ok(Vec::new())
    }

    /// What is set for the extension `name`. With changes, it is as it
    /// would be with them, to see that it works before they are kept.
    fn extension(&self, name: &str, _changes: &[ExtensionChange]) -> Result<ExtensionSet, String> {
        Err(format!("there is no extension {name}"))
    }

    /// Keeps changes of what is set for the extension `name`, all of them or
    /// none.
    fn keep_extension(&self, _name: &str, _changes: &[ExtensionChange]) -> Result<(), String> {
        Err(NOTHING_KEPT.to_string())
    }

    /// Takes out what the user chose for the extension `name`, and says what
    /// that leaves.
    fn remove_extension(&self, _name: &str) -> Result<String, String> {
        Err(NOTHING_KEPT.to_string())
    }

    /// The limits of the runs that start now.
    fn limits(&self) -> Result<Limits, String> {
        Ok(Limits::default())
    }

    /// The directories of the skills that come with what the user has, such
    /// as the plugins, besides their own.
    fn skills(&self) -> Result<Vec<PathBuf>, String> {
        Ok(Vec::new())
    }

    /// Changes the system setting `name`, where an empty value gives it
    /// back to its default, and says what it did.
    fn set(&self, _name: &str, _value: &str) -> Result<String, String> {
        Err(NOTHING_KEPT.to_string())
    }

    /// The changes [`Configuration::set`] takes, as `name=value`.
    fn settings(&self) -> Result<Vec<Listing>, String> {
        Ok(Vec::new())
    }

    /// Everything that is chosen, and what applies where nothing is, for a
    /// person to read.
    fn shown(&self) -> Result<Vec<Section>, String> {
        Ok(Vec::new())
    }
}

/// What is set for a provider.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Set {
    /// How it is started, in words.
    pub started: String,
    /// The model a new session starts with. Empty when none is.
    pub model: String,
    /// The provider's configuration, as an object. The provider is started
    /// with it by whoever connects it; the harness reads from it the values
    /// of what the provider describes as options, which go with every
    /// request under those chosen.
    pub config: Option<Value>,
    /// The fields of the configuration the user set, as an object. The
    /// others are as the provider comes.
    pub own: Option<Value>,
    /// What brings the provider, in words, when the user did not register
    /// it.
    pub origin: Option<String>,
}

/// A change of what is set for a provider.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// Registers it.
    Register {
        command: Vec<String>,
        /// Its configuration, as an object, when it has any.
        config: Option<Value>,
    },
    /// Sets the model a new session starts with, or takes it out.
    Model(Option<String>),
    /// Sets a field of its configuration, or takes it out.
    Field(String, Option<Value>),
}

/// What is set for an extension.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExtensionSet {
    /// The extension as it is started.
    pub program: Program,
    /// How it is started, in words.
    pub started: String,
    /// The fields of the configuration the user set, as an object. The
    /// others are as the extension comes.
    pub own: Option<Value>,
    /// The tools of rumbo's the user has it take the place of, when they
    /// said any. Otherwise they are those it comes with.
    pub own_replaces: Vec<String>,
    /// What brings the extension, in words, when the user did not register
    /// it.
    pub origin: Option<String>,
}

/// A change of what is set for an extension.
#[derive(Debug, Clone, PartialEq)]
pub enum ExtensionChange {
    /// Registers it.
    Register {
        command: Vec<String>,
        /// Its configuration, as an object, when it has any.
        config: Option<Value>,
        replaces: Vec<String>,
    },
    /// Sets the tools of rumbo's it takes the place of, where none gives
    /// rumbo's back.
    Replaces(Vec<String>),
    /// Sets a field of its configuration, or takes it out.
    Field(String, Option<Value>),
}

/// The limits of a run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Limits {
    /// The limit on the length of an answer. `None` is the provider's own.
    pub max_tokens: Option<u32>,
    /// Ends a run that keeps going. `None` means no limit.
    pub max_turns: Option<usize>,
    /// When the conversation is replaced by a summary of it.
    pub compact_at: CompactAt,
}

/// The size a conversation is summarized at when the provider does not say
/// how large the model's context is.
const UNSIZED: u64 = 150_000;

/// How much of the model's context a conversation takes before it is
/// replaced by a summary. The rest is room for the next step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactAt {
    Never,
    /// In percent.
    Share(u8),
}

impl Default for CompactAt {
    fn default() -> Self {
        Self::Share(80)
    }
}

impl CompactAt {
    /// How many tokens that is of a context that holds `window`, when the
    /// provider said. Nothing is never.
    pub fn limit(self, window: Option<u64>) -> Option<u64> {
        match (self, window) {
            (Self::Never, _) => None,
            (Self::Share(share), Some(window)) if window > 0 => {
                Some(window * u64::from(share) / 100)
            }
            (Self::Share(_), _) => Some(UNSIZED),
        }
    }
}

/// A part of what is chosen, as a person is shown it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Section {
    pub title: String,
    pub rows: Vec<Row>,
}

/// A value, with its name and where it comes from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    pub name: String,
    pub value: String,
    pub from: String,
    /// Whether it belongs to the row before it that does not.
    pub nested: bool,
}

impl Row {
    pub fn new(name: impl Into<String>, value: impl Into<String>, from: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            from: from.into(),
            nested: false,
        }
    }

    /// A row with a value of a configuration.
    pub fn of(name: impl Into<String>, value: &Value, from: impl Into<String>) -> Self {
        Self::new(name, shown(value), from)
    }

    /// The row as one that belongs to the one before it.
    pub fn nested(self) -> Self {
        Self {
            nested: true,
            ..self
        }
    }
}

/// The sections as text, with the values and where they come from under
/// each other.
pub fn written(sections: &[Section]) -> String {
    let name = |row: &Row| format!("{}{}", if row.nested { "    " } else { "  " }, row.name);
    let rows = || sections.iter().flat_map(|section| &section.rows);

    let names = rows().map(|row| name(row).chars().count()).max();
    let values = rows().map(|row| row.value.chars().count()).max();
    let (names, values) = (names.unwrap_or_default(), values.unwrap_or_default());

    let sections: Vec<String> = sections
        .iter()
        .map(|section| {
            let mut lines = vec![section.title.clone()];

            lines.extend(section.rows.iter().map(|row| {
                let line = format!("{:names$}  {:values$}  {}", name(row), row.value, row.from);

                line.trim_end().to_string()
            }));

            lines.join("\n")
        })
        .collect();

    sections.join("\n\n")
}
