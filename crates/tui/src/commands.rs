//! What a person can ask besides a task, as a line that starts with a slash
//! and a name: the functions the host, the provider, and the extensions
//! describe, and the few things only this front end does.

use rumbo_client::wire::{self, Choice, Described, Function};
use serde_json::{Map, Value};

/// Who does what a command asks.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Source {
    /// This front end itself.
    Own(Own),
    Host,
    Provider,
    Extension(String),
}

/// What this front end does by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Own {
    Help,
    Continue,
    /// Goes to a new session.
    New,
    /// Looks for a session to go to.
    Sessions,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Command {
    /// What is written after the slash.
    pub name: String,
    pub source: Source,
    pub function: Function,
}

impl Command {
    /// How it is written, with what it takes.
    pub fn usage(&self) -> String {
        let mut usage = format!("/{}", self.name);
        let order = ordered(&self.function);

        for param in &self.function.params {
            let name = &param.name;

            usage.push_str(&match (order.contains(&param), param.optional) {
                (false, _) => format!(" [{name}=…]"),
                (true, true) => format!(" [{name}]"),
                (true, false) => format!(" <{name}>"),
            });
        }

        usage
    }
}

/// The functions that are commands, and those that only list what one takes.
#[derive(Debug, Default)]
pub(crate) struct Commands {
    all: Vec<Command>,
}

impl Commands {
    /// The commands there are. A function of the provider that is called as
    /// one of the host, or of this front end, says whose it is.
    pub fn new(host: &[Function], described: &Described) -> Self {
        let own = |own: Own, name: &str, description: &str| Command {
            name: name.to_string(),
            source: Source::Own(own),
            function: Function {
                name: name.to_string(),
                description: description.to_string(),
                ..Function::default()
            },
        };

        let mut commands = Self {
            all: vec![
                own(
                    Own::Help,
                    "help",
                    "Show the keys, and the commands there are",
                ),
                own(
                    Own::Continue,
                    "continue",
                    "Go on with the last run, when it failed or was stopped",
                ),
                own(
                    Own::New,
                    "new",
                    "Leave this session, and start a new one in its directory",
                ),
                own(
                    Own::Sessions,
                    "sessions",
                    "Find a session, of this directory or of any, and go to it",
                ),
            ],
        };

        for function in host {
            commands.add(function.name.clone(), Source::Host, function);
        }

        for function in &described.offers.functions {
            let name = match commands.find(&function.name) {
                Some(_) => format!("provider-{}", function.name),
                None => function.name.clone(),
            };

            commands.add(name, Source::Provider, function);
        }

        for extension in &described.extensions {
            for function in &extension.functions {
                let name = format!("{}-{}", extension.name, function.name);

                commands.add(name, Source::Extension(extension.name.clone()), function);
            }
        }

        commands
    }

    fn add(&mut self, name: String, source: Source, function: &Function) {
        if self.find(&name).is_none() {
            self.all.push(Command {
                name,
                source,
                function: function.clone(),
            });
        }
    }

    pub fn find(&self, name: &str) -> Option<&Command> {
        self.all.iter().find(|command| command.name == name)
    }

    /// The function `name` of `source`, also one that is no command.
    pub fn function(&self, source: &Source, name: &str) -> Option<&Command> {
        self.all
            .iter()
            .find(|command| command.source == *source && command.function.name == name)
    }

    /// Those a person is offered.
    pub fn offered(&self) -> impl Iterator<Item = &Command> {
        self.all.iter().filter(|command| !command.function.lists)
    }
}

/// Reads a line that asks for a command: its name, and what follows it. A
/// path such as /etc/hosts is none, so it can start a task.
pub(crate) fn written(line: &str) -> Option<(&str, &str)> {
    let line = line.strip_prefix('/')?;
    let (name, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));

    let is_name = name.starts_with(|first: char| first.is_ascii_lowercase())
        && name.chars().all(|each| {
            each.is_ascii_lowercase() || each.is_ascii_digit() || each == '_' || each == '-'
        });

    is_name.then_some((name, rest))
}

/// The parameters the words after a command go to, in turn. One that can be
/// left out and comes before one that cannot is not among them: it is given
/// by name, as `name=value`, so that leaving it out does not give its word
/// to another.
fn ordered(function: &Function) -> Vec<&Choice> {
    let params = &function.params;

    params
        .iter()
        .enumerate()
        .filter(|(index, param)| {
            !param.optional || params[index + 1..].iter().all(|later| later.optional)
        })
        .map(|(_, param)| param)
        .collect()
}

/// What is written after a command, as the values of its parameters.
#[derive(Debug, Default)]
pub(crate) struct Given<'a> {
    values: Vec<(&'a Choice, &'a str)>,
    /// The parameter being written, when one is, and the byte its value
    /// starts at.
    pub writing: Option<(&'a Choice, usize)>,
}

impl<'a> Given<'a> {
    /// Reads `rest`. The last parameter takes all the words that are left.
    pub fn read(function: &'a Function, rest: &'a str) -> Self {
        let mut given = Self::default();
        let mut pending = ordered(function);
        let mut at = 0;

        loop {
            at += rest[at..].len() - rest[at..].trim_start().len();

            if at == rest.len() || pending.is_empty() {
                break;
            }

            let end = rest[at..]
                .find(char::is_whitespace)
                .map_or(rest.len(), |length| at + length);

            let word = &rest[at..end];

            let named = word.split_once('=').and_then(|(name, value)| {
                let param = function
                    .params
                    .iter()
                    .find(|param| param.optional && param.name == name)?;

                given.value(name).is_none().then_some((param, value))
            });

            if let Some((param, value)) = named {
                given.values.push((param, value));
                pending.retain(|other| other.name != param.name);
                at = end;

                continue;
            }

            let param = pending.remove(0);
            let last = function.params.last() == Some(param);

            let (value, end) = match last {
                true => (rest[at..].trim_end(), rest.len()),
                false => (word, end),
            };

            given.values.push((param, value));

            if end == rest.len() {
                given.writing = Some((param, at));
            }

            at = end;
        }

        // After a blank comes the next one.
        if given.writing.is_none() && (rest.is_empty() || rest.ends_with(char::is_whitespace)) {
            given.writing = pending.first().map(|param| (*param, rest.len()));
        }

        given
    }

    pub fn value(&self, name: &str) -> Option<&'a str> {
        self.values
            .iter()
            .find(|(param, _)| param.name == name)
            .map(|(_, value)| *value)
    }

    /// Whether everything the function needs is there.
    pub fn is_whole(&self, function: &Function) -> bool {
        let missing = |param: &Choice| !param.optional && self.value(&param.name).is_none();

        !function.params.iter().any(missing)
    }

    /// Whether the function takes something that is not there yet, which may
    /// be something that can be left out.
    pub fn takes_more(&self, function: &Function) -> bool {
        ordered(function)
            .iter()
            .any(|param| self.value(&param.name).is_none())
    }

    /// The values as the function takes them, each in the type it says.
    pub fn params(&self, command: &Command) -> Result<Value, String> {
        if !self.is_whole(&command.function) {
            return Err(format!("usage: {}", command.usage()));
        }

        let mut params = Map::new();

        for (param, value) in &self.values {
            params.insert(param.name.clone(), typed(param, value)?);
        }

        Ok(Value::Object(params))
    }
}

fn typed(param: &Choice, value: &str) -> Result<Value, String> {
    let name = &param.name;

    match param.kind.as_str() {
        "boolean" => value
            .parse::<bool>()
            .map(Value::from)
            .map_err(|_| format!("{name} is true or false")),

        "number" => value
            .parse::<serde_json::Number>()
            .map(Value::from)
            .map_err(|_| format!("{name} is a number")),

        _ if !param.accepted.is_empty() && !param.accepted.iter().any(|each| each == value) => {
            Err(format!("{name} is one of: {}", param.accepted.join(", ")))
        }

        _ => Ok(value.into()),
    }
}

/// What a function that is not the host's answered, whose shape is its own,
/// in words: a text or a list when it has the shape of one.
pub(crate) fn worded(result: &Value) -> String {
    let answer: wire::Answer = serde_json::from_value(result.clone()).unwrap_or_default();

    if !answer.text.is_empty() {
        return answer.text;
    }

    if !answer.values.is_empty() {
        return listed(&answer.values);
    }

    match result {
        Value::Null => "done".to_string(),
        Value::Object(fields) if fields.is_empty() => "done".to_string(),
        Value::String(text) => text.clone(),
        result => serde_json::to_string_pretty(result).unwrap_or_default(),
    }
}

/// Values one to a line, with what describes each.
pub(crate) fn listed(values: &[wire::Item]) -> String {
    let lines: Vec<String> = values
        .iter()
        .map(|item| {
            let details = [&item.value, &item.label, &item.description];

            details
                .into_iter()
                .filter(|detail| !detail.is_empty())
                .map(String::as_str)
                .collect::<Vec<&str>>()
                .join("  ")
        })
        .collect();

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn function(params: Value) -> Command {
        Command {
            name: "do".to_string(),
            source: Source::Host,
            function: serde_json::from_value(json!({"name": "do", "params": params})).unwrap(),
        }
    }

    #[test]
    fn a_command_is_a_slash_and_a_name() {
        assert_eq!(written("/status"), Some(("status", "")));
        assert_eq!(written("/use one  two"), Some(("use", "one  two")));

        for task in ["status", "/", "/etc/hosts is wrong", "/Use", "// a comment"] {
            assert_eq!(written(task), None, "{task}");
        }
    }

    #[test]
    fn the_words_after_a_command_are_its_parameters() {
        let add = function(json!([
            {"name": "name"},
            {"name": "config", "optional": true},
            {"name": "command"},
        ]));

        assert_eq!(add.usage(), "/do <name> [config=…] <command>");

        let params =
            |command: &Command, rest: &str| Given::read(&command.function, rest).params(command);

        assert_eq!(
            params(&add, "notes python3  a.py --x=1 "),
            Ok(json!({"name": "notes", "command": "python3  a.py --x=1"}))
        );

        assert_eq!(
            params(&add, "config={} notes python3"),
            Ok(json!({"config": "{}", "name": "notes", "command": "python3"}))
        );

        assert_eq!(
            params(&add, "notes"),
            Err("usage: /do <name> [config=…] <command>".to_string())
        );

        let set = function(json!([
            {"name": "on", "type": "boolean"},
            {"name": "many", "type": "number", "optional": true},
            {"name": "level", "enum": ["low", "high"], "optional": true},
        ]));

        assert_eq!(set.usage(), "/do <on> [many] [level]");
        assert_eq!(
            params(&set, "true 3 high"),
            Ok(json!({"on": true, "many": 3, "level": "high"}))
        );
        assert_eq!(params(&set, "false"), Ok(json!({"on": false})));
        assert_eq!(params(&set, "yes"), Err("on is true or false".to_string()));
        assert_eq!(
            params(&set, "true level=mid"),
            Err("level is one of: low, high".to_string())
        );
    }

    #[test]
    fn the_parameter_being_written_is_known() {
        let command = function(json!([{"name": "provider"}, {"name": "model"}]));

        let writing = |rest: &str| {
            let given = Given::read(&command.function, rest);

            given.writing.map(|(param, at)| (param.name.clone(), at))
        };

        let at = |name: &str, at: usize| Some((name.to_string(), at));

        assert_eq!(writing(""), at("provider", 0));
        assert_eq!(writing("cla"), at("provider", 0));
        assert_eq!(writing("claude "), at("model", 7));
        assert_eq!(writing("claude hai"), at("model", 7));
        assert_eq!(writing("claude a b"), at("model", 7));
    }
}
