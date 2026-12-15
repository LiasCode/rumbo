use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny, Visitor};
use serde_json::{Map, Value};

use crate::error::Error;

/// What the user chose, as the configuration file holds it, and nothing
/// else: a value that is there is one somebody set. The file is the one
/// the rumbo written in Go keeps, and is only read here.
///
/// A key rumbo does not know is refused, so that a misspelled one is not
/// ignored.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default, deserialize_with = "or_default")]
    pub system: System,
    #[serde(default, deserialize_with = "or_default")]
    pub providers: BTreeMap<String, Option<Provider>>,
    #[serde(default, deserialize_with = "or_default")]
    pub frontends: BTreeMap<String, Option<Frontend>>,
    /// Extensions are not started yet, so what is chosen for them is not
    /// read.
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "the key is accepted, and what it holds is not read yet"
    )]
    extensions: IgnoredAny,
    #[serde(default, deserialize_with = "or_default")]
    pub plugins: BTreeMap<String, Option<Plugin>>,
}

/// The settings of rumbo itself. Each takes one value.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct System {
    /// The provider a new session starts with.
    pub default_provider: Option<Text>,
    /// The front end rumbo starts.
    pub frontend: Option<Text>,
    /// The limit on the length of an answer. Zero is the provider's own.
    pub max_tokens: Option<Text>,
    /// The turns a run takes at most. Zero is no limit.
    pub max_turns: Option<Text>,
    /// When a conversation is summarized, and whether the model has the
    /// computer tool: neither is done yet, so they are not read.
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "the key is accepted, and what it holds is not read yet"
    )]
    compact_at: IgnoredAny,
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "the key is accepted, and what it holds is not read yet"
    )]
    computer: IgnoredAny,
}

/// What is chosen for a provider.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    /// The program and its arguments. Without one, the provider is one a
    /// plugin brings, and the rest is chosen for that one.
    pub command: Option<Vec<String>>,
    /// The model a new session starts with.
    pub model: Option<Text>,
    /// Its configuration, whose meaning is the provider's.
    pub config: Option<Map<String, Value>>,
}

/// What is chosen for a front end.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frontend {
    pub command: Option<Vec<String>>,
    pub config: Option<Map<String, Value>>,
}

/// What the file keeps of a plugin: where it comes from.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plugin {
    /// The directory it was added from, or the address of its repository.
    pub source: Option<String>,
    /// The tools its extensions take the place of, which is not read while
    /// extensions are not started.
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "the key is accepted, and what it holds is not read yet"
    )]
    replaces: IgnoredAny,
}

impl Config {
    /// Reads the configuration file. One that is not there chose nothing.
    pub fn read(path: &Path) -> Result<Self, Error> {
        let written = match fs::read_to_string(path) {
            Ok(written) => written,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(Error::said(format!("{}: {error}", path.display()))),
        };

        read(&written).map_err(|error| Error::said(format!("{}: {error}", path.display())))
    }
}

/// Reads a document written in YAML. One with nothing in it, or nothing
/// but comments, holds the default. On and off, and yes and no, are text,
/// as the rumbo written in Go reads them: both have the same file.
pub(crate) fn read<T>(written: &str) -> Result<T, serde_saphyr::Error>
where
    T: Default + for<'de> Deserialize<'de>,
{
    let options = serde_saphyr::options! { strict_booleans: true };
    let read: Option<T> = serde_saphyr::from_str_with_options(written, options)?;

    Ok(read.unwrap_or_default())
}

/// A key written with nothing after it is the same as leaving it out.
fn or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// One value as the user typed it, whatever YAML takes it for: 300 and on
/// are text here, and what reads a setting says what it accepts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Text(pub String);

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Typed;

        impl Visitor<'_> for Typed {
            type Value = Text;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("one value")
            }

            fn visit_str<E>(self, value: &str) -> Result<Text, E> {
                Ok(Text(value.to_string()))
            }

            fn visit_bool<E>(self, value: bool) -> Result<Text, E> {
                Ok(Text(value.to_string()))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Text, E> {
                Ok(Text(value.to_string()))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Text, E> {
                Ok(Text(value.to_string()))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Text, E> {
                Ok(Text(value.to_string()))
            }
        }

        deserializer.deserialize_any(Typed)
    }
}

impl System {
    /// The limit on the length of an answer, when there is one.
    pub fn max_tokens(&self) -> Result<Option<u32>, Error> {
        count("max_tokens", self.max_tokens.as_ref())
    }

    /// The turns a run takes at most, when there is a limit.
    pub fn max_turns(&self) -> Result<Option<usize>, Error> {
        count("max_turns", self.max_turns.as_ref())
    }
}

/// Reads a setting that counts something. Zero is the same as not set.
fn count<T>(name: &str, written: Option<&Text>) -> Result<Option<T>, Error>
where
    T: std::str::FromStr + Default + PartialEq,
{
    let Some(Text(written)) = written else {
        return Ok(None);
    };

    let number = written.parse::<T>().map_err(|_| {
        Error::said(format!(
            "the setting {name} must be a whole number, zero or more, got {written:?}"
        ))
    })?;

    Ok(Some(number).filter(|number| *number != T::default()))
}
