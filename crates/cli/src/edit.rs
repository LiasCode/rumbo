//! How rumbo changes the configuration file: one value at a time, leaving
//! the rest, comments included, as the person who wrote it left it. The
//! text is edited and not written anew, and what comes out is read again
//! before it is kept: when it does not say what was meant, or anything else
//! in it would be read in another way, the file stays as it was.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde_json::{Map, Value};
use yaml_edit::{AsYaml, Mapping, YamlFile};

use crate::config::{self, Config};
use crate::error::Error;

/// A change of one value of the file, found by the keys that lead to it.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    Put(Vec<String>, Value),
    /// Takes the key out, and what holds it, too, when nothing is left
    /// there.
    Take(Vec<String>),
}

impl Edit {
    pub fn put(keys: &[&str], value: Value) -> Self {
        Self::Put(owned(keys), value)
    }

    pub fn take(keys: &[&str]) -> Self {
        Self::Take(owned(keys))
    }
}

fn owned(keys: &[&str]) -> Vec<String> {
    keys.iter().map(|key| key.to_string()).collect()
}

/// Makes in the configuration file at `path` the changes `decide` says,
/// which is given what the file holds: all of them, or none. The directory is held from before the file is
/// read until it is written, so two processes do not lose each other's
/// change. A file rumbo cannot read is not changed.
pub fn change(
    path: &Path,
    decide: impl FnOnce(&Config) -> Result<Vec<Edit>, Error>,
) -> Result<(), Error> {
    // A file that is a link, as one kept with someone's dotfiles is, stays
    // one: what it points to is what is replaced.
    let path: PathBuf = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let dir = path.parent().unwrap_or(Path::new("."));

    rumbo_files::private_dir(dir)?;

    let _held = rumbo_files::hold(dir)?;

    let written = match fs::read_to_string(&path) {
        Ok(written) => written,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };

    let wrong = |why: String| Error::said(format!("{}: {why}", path.display()));

    let config = config::read::<Config>(&written).map_err(|error| wrong(error.to_string()))?;

    let changed = decide(&config)?
        .iter()
        .try_fold(written.clone(), |written, edit| edited(&written, edit))
        .map_err(wrong)?;

    if changed != written {
        rumbo_files::replace(&path, changed.as_bytes())?;
    }

    Ok(())
}

/// The text of the file with a change made in it.
fn edited(written: &str, edit: &Edit) -> Result<String, String> {
    let mut meant = read(written)?;

    let changed = match edit {
        Edit::Put(keys, value) => {
            mean(&mut meant, keys, value);

            put(written, keys, value)
        }

        Edit::Take(keys) => match emptied(&meant, keys) {
            Some(keys) => {
                forget(&mut meant, keys);

                take(written, keys)
            }

            None => return Ok(written.to_string()),
        },
    };

    let (Edit::Put(keys, _) | Edit::Take(keys)) = edit;

    changed
        .filter(|changed| read(changed).is_ok_and(|read| read == meant))
        .ok_or_else(|| {
            format!(
                "{} cannot be changed without changing something else in the file; change it by \
                 hand",
                keys.join(".")
            )
        })
}

/// What a text says, which is an object also when it says nothing.
fn read(written: &str) -> Result<Value, String> {
    let said: Map<String, Value> = config::read(written).map_err(|error| error.to_string())?;

    Ok(Value::Object(said))
}

/// Puts `value` in `held` under `keys`, making what holds it.
fn mean(held: &mut Value, keys: &[String], value: &Value) {
    let mut at = held;

    for key in keys {
        if !at.is_object() {
            *at = Value::Object(Map::new());
        }

        at = &mut at[key.as_str()];
    }

    *at = value.clone();
}

/// The keys that lead to what has to go for the one at `keys` to be taken
/// out: the one that holds it, when it holds nothing else, and so on up.
/// There are none when there is nothing at `keys`.
fn emptied<'a>(held: &Value, keys: &'a [String]) -> Option<&'a [String]> {
    let holders = keys.iter().try_fold(vec![held], |mut holders, key| {
        let next = holders.last()?.get(key)?;

        holders.push(next);

        Some(holders)
    })?;

    let mut goes = keys.len();

    while goes > 1
        && holders[goes - 1]
            .as_object()
            .is_some_and(|all| all.len() == 1)
    {
        goes -= 1;
    }

    Some(&keys[..goes])
}

/// Takes what is at `keys` out of `held`.
fn forget(held: &mut Value, keys: &[String]) {
    let Some((last, holders)) = keys.split_last() else {
        return;
    };

    let holder = holders.iter().try_fold(held, |at, key| at.get_mut(key));

    if let Some(Value::Object(fields)) = holder {
        fields.shift_remove(last);
    }
}

/// The text with `value` at `keys`, or nothing when it has no place there.
fn put(written: &str, keys: &[String], value: &Value) -> Option<String> {
    let (last, holders) = keys.split_last()?;

    // What holds other values, and is not there yet, is written as a person
    // would: a line for each, and not all of them in one.
    if let Value::Object(fields) = value
        && !fields.is_empty()
        && !holds(written, keys)
    {
        return fields
            .iter()
            .try_fold(written.to_string(), |written, (field, value)| {
                put(
                    &written,
                    &[keys, std::slice::from_ref(field)].concat(),
                    value,
                )
            });
    }

    let (file, mut at) = match root(written) {
        Some(found) => found,

        // Nothing is there yet, or nothing but comments, which are kept.
        None => {
            let mut begun = without_empty(written);

            if !begun.is_empty() && !begun.ends_with('\n') {
                begun.push('\n');
            }

            root(&format!("{begun}{}:\n", holders.first()?))?
        }
    };

    for key in holders {
        if at.get_mapping(key).is_none() {
            at.set(key, Mapping::new());
        }

        at = at.get_mapping(key)?;
    }

    match value {
        // Text that starts as a number does can be read as one in more ways
        // than are worth knowing, so it goes between quotes.
        Value::String(text) if !text.starts_with(|first: char| "0123456789+-.".contains(first)) => {
            place(&at, keys, last, text);
        }

        // JSON is YAML, too.
        other => {
            let (_parsed, holder) = root(&format!("value: {}\n", json(other)))?;

            place(&at, keys, last, holder.get("value")?);
        }
    }

    Some(file.to_string())
}

/// Whether there is something at `keys`.
fn holds(written: &str, keys: &[String]) -> bool {
    read(written).is_ok_and(|said| {
        keys.iter()
            .try_fold(&said, |at, key| at.get(key))
            .is_some_and(|there| !there.is_null())
    })
}

/// The order the settings of a program are written in, as a person expects
/// to read them.
const COMMAND: &str = "command";
const MODEL: &str = "model";
const REPLACES: &str = "replaces";
const CONFIG: &str = "config";

/// Sets `key` in a mapping. The model of a program that had none, or what
/// it replaces, goes after its command and before its configuration.
fn place(mapping: &Mapping, keys: &[String], key: &str, value: impl AsYaml) {
    let of_a_program =
        keys.len() == 3 && [MODEL, REPLACES].contains(&key) && !mapping.contains_key(key);

    if of_a_program && mapping.contains_key(COMMAND) {
        mapping.insert_after(COMMAND, key, value);
    } else if of_a_program && mapping.contains_key(CONFIG) {
        mapping.insert_before(CONFIG, key, value);
    } else {
        mapping.set(key, value);
    }
}

/// The text without what is at `keys`.
fn take(written: &str, keys: &[String]) -> Option<String> {
    let (last, holders) = keys.split_last()?;
    let (file, root) = root(written)?;

    holders
        .iter()
        .try_fold(root, |at, key| at.get_mapping(key))?
        .remove(last)?;

    Some(without_empty(&file.to_string()))
}

/// The file a text is, and the mapping at its root, when it has one that
/// holds something.
fn root(written: &str) -> Option<(YamlFile, Mapping)> {
    let file = YamlFile::from_str(written).ok()?;
    let root = file.document()?.as_mapping()?;

    (!root.is_empty()).then_some((file, root))
}

/// The text without the `{}` that stands for a file with nothing in it,
/// which a person would leave out. What is put there later starts anew
/// instead of going between the braces.
fn without_empty(written: &str) -> String {
    let empty = read(written).is_ok_and(|said| said == Value::Object(Map::new()));

    if !empty {
        return written.to_string();
    }

    written
        .split_inclusive('\n')
        .filter(|line| line.trim() != "{}")
        .collect()
}

/// A value as JSON, a list with the spaces a person leaves in one.
fn json(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(Value::to_string).collect();

            format!("[{}]", items.join(", "))
        }

        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A file as a person writes it.
    const OWN: &str = "\
# what I use
system:
  default_provider: local # at home
  max_turns:

providers:
  local:
    command: [ollama-provider, --fast]
    # its own
    config:
      # where it listens
      base_url: http://localhost:11434/v1
      context_window: 32768 # tokens
  other: {command: [x], config: {a: 1}}
frontends:
  tui:
    config:
";

    fn put(written: &str, keys: &[&str], value: Value) -> String {
        edited(written, &Edit::put(keys, value)).unwrap()
    }

    fn take(written: &str, keys: &[&str]) -> String {
        edited(written, &Edit::take(keys)).unwrap()
    }

    #[test]
    fn a_program_is_registered_as_a_person_would_write_it() {
        let notes = json!({
            "command": ["python3", "/notes.py"],
            "replaces": ["bash"],
            "config": {"most": 3, "where": {"dir": "/notes"}},
        });

        let registered = "\
extensions:
  notes:
    command: [\"python3\", \"/notes.py\"]
    replaces: [\"bash\"]
    config:
      most: 3
      where:
        dir: /notes
";

        let keys = ["extensions", "notes"];

        assert_eq!(put("", &keys, notes.clone()), registered);
        assert_eq!(put(OWN, &keys, notes), format!("{OWN}{registered}"));
        assert_eq!(take(registered, &keys), "");
    }

    #[test]
    fn what_a_person_wrote_stays_when_something_else_changes() {
        for (keys, value, from, to) in [
            (
                vec!["system", "max_turns"],
                json!(90),
                "  max_turns:\n",
                "  max_turns: 90\n",
            ),
            (
                vec!["system", "default_provider"],
                json!("other"),
                "local # at home",
                "other # at home",
            ),
            (
                vec!["providers", "local", "config", "context_window"],
                json!(65536),
                "32768 # tokens",
                "65536 # tokens",
            ),
            (
                vec!["providers", "local", "config", "stream"],
                json!(true),
                "# tokens\n",
                "# tokens\n      stream: true\n",
            ),
            (
                vec!["providers", "local", "model"],
                json!("qwen3-coder"),
                "--fast]\n",
                "--fast]\n    model: qwen3-coder\n",
            ),
            (
                vec!["providers", "other", "config", "b"],
                json!("x"),
                "{a: 1}",
                "{a: 1, b: x}",
            ),
            (
                vec!["providers", "new", "command"],
                json!(["run", "two words"]),
                "config: {a: 1}}\n",
                "config: {a: 1}}\n  new:\n    command: [\"run\", \"two words\"]\n",
            ),
        ] {
            assert_eq!(
                put(OWN, &keys, value),
                OWN.replacen(from, to, 1),
                "{keys:?}"
            );
        }
    }

    #[test]
    fn what_is_taken_out_takes_what_held_nothing_else() {
        assert_eq!(
            take(OWN, &["providers", "local", "config", "context_window"]),
            OWN.replacen("      context_window: 32768 # tokens\n", "", 1)
        );

        // The configuration goes with its last field, and the rest of the
        // provider stays.
        assert_eq!(
            take(OWN, &["providers", "other", "config", "a"]),
            OWN.replacen("{command: [x], config: {a: 1}}", "{command: [x]}", 1)
        );

        assert_eq!(
            take(
                "system:\n  a: 1\nproviders:\n  x:\n    config:\n      k: 1\n",
                &["providers", "x", "config", "k"]
            ),
            "system:\n  a: 1\n"
        );

        // What is not there needs nothing taken.
        assert_eq!(take(OWN, &["providers", "nope", "model"]), OWN);
    }

    #[test]
    fn a_file_with_nothing_chosen_takes_the_first_value() {
        for (written, begun) in [
            ("", ""),
            ("# nothing yet\n", "# nothing yet\n"),
            ("# nothing yet", "# nothing yet\n"),
            ("{}\n", ""),
        ] {
            let chosen = put(written, &["system", "max_turns"], json!(9));

            assert_eq!(chosen, format!("{begun}system:\n  max_turns: 9\n"));

            // And is as it was once the value is taken out.
            assert_eq!(take(&chosen, &["system", "max_turns"]), begun);
        }
    }

    #[test]
    fn every_value_reads_back_as_it_was_put() {
        for value in [
            json!(""),
            json!("~"),
            json!("null"),
            json!("true"),
            json!("on"),
            json!("1_000"),
            json!("012"),
            json!("1e3"),
            json!("-x"),
            json!(" a "),
            json!("a: b #c"),
            json!("it's \"so\""),
            json!("C:\\x"),
            json!("two\nlines"),
            json!("ñ 😀"),
            json!(1.0),
            json!(0.1),
            json!(-3),
            json!(u64::MAX),
            json!(false),
            json!(["a", 1, null]),
            json!({"a": {"b": [1, "x: y"]}}),
        ] {
            for keys in [
                ["providers", "local", "config", "base_url"],
                ["providers", "local", "config", "fresh"],
                ["providers", "other", "config", "a"],
            ] {
                let changed = read(&put(OWN, &keys, value.clone())).unwrap();

                assert_eq!(
                    changed["providers"][keys[1]]["config"][keys[3]], value,
                    "{keys:?}"
                );
            }
        }
    }

    #[test]
    fn a_change_that_would_change_something_else_is_refused() {
        // Both are the same one, so neither can change alone.
        let shared = "providers:\n  a: &same\n    config: {k: 1}\n  b: *same\n";

        assert_eq!(
            edited(
                shared,
                &Edit::put(&["providers", "a", "config", "k"], json!(2))
            ),
            Err(
                "providers.a.config.k cannot be changed without changing something else in the \
                 file; change it by hand"
                    .to_string()
            )
        );
    }

    #[test]
    fn a_file_is_changed_where_it_is_and_only_when_it_can_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kept").join("config.yaml");
        let turns = |_: &Config| Ok(vec![Edit::put(&["system", "max_turns"], json!(9))]);

        // It is made, with its directory, when it is not there.
        change(&path, turns).unwrap();

        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "system:\n  max_turns: 9\n"
        );

        for unreadable in ["system:\n  max_turns: [1\n", "sistem:\n  max_turns: 1\n"] {
            fs::write(&path, unreadable).unwrap();

            assert!(change(&path, turns).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), unreadable);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_is_a_link_stays_one() {
        let dir = tempfile::tempdir().unwrap();
        let (file, link) = (dir.path().join("mine.yaml"), dir.path().join("config.yaml"));

        fs::write(&file, "system:\n  max_turns: 1\n").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();

        change(&link, |_| {
            Ok(vec![Edit::put(&["system", "max_turns"], json!(9))])
        })
        .unwrap();

        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "system:\n  max_turns: 9\n"
        );
    }
}
