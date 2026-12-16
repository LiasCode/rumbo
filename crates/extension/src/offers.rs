use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rumbo_core::{CancellationToken, Tool, ToolDef};

use crate::connection::{ExtensionError, Hello};
use crate::extensions::{Extensions, Program};
use crate::host::Nothing;
use crate::tool::ExtensionTool;
use crate::wire;

/// How long an extension gets to say a section, which a run waits for before
/// it starts.
const SECTION_TIME: Duration = Duration::from_secs(10);

/// How much of a section the model is told: it is paid for on every request.
const MAX_SECTION_BYTES: usize = 8_000;

/// Whose the names rumbo has are, as an extension is told.
const RUMBO: &str = "rumbo";

/// What a run has of rumbo's own.
#[derive(Clone, Default)]
pub struct Own {
    pub tools: Vec<Arc<dyn Tool>>,
    /// The names of the sections the model is told.
    pub sections: Vec<String>,
}

/// What the extensions give a run, besides what it has of rumbo's own.
pub struct Offers {
    extensions: Arc<Extensions>,
    own: Own,
    /// The tools, each with its extension, in the order they are declared.
    tools: Vec<(String, ToolDef)>,
    /// The names of the sections, each with its extension.
    sections: Vec<(String, String)>,
    /// The tools of rumbo's that one of theirs takes the place of.
    replaced: Vec<String>,
    /// Whose each name is.
    tool_owners: HashMap<String, String>,
    section_owners: HashMap<String, String>,
}

/// A section as an extension says it now. Without a text it could not be
/// said, so what the model was told of it last still stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    pub name: String,
    pub text: Option<String>,
}

impl Offers {
    pub(crate) fn new(extensions: Arc<Extensions>, own: Own) -> Self {
        let rumbos = |name: String| (name, RUMBO.to_string());

        Self {
            tool_owners: names(&own.tools).into_iter().map(rumbos).collect(),
            section_owners: own.sections.iter().cloned().map(rumbos).collect(),
            extensions,
            own,
            tools: Vec::new(),
            sections: Vec::new(),
            replaced: Vec::new(),
        }
    }

    /// Adds what an extension declared, or says what of it the model or a
    /// front end cannot be given. A model API that refuses a declaration
    /// would fail every request of the run.
    pub(crate) fn add(
        &mut self,
        program: &Program,
        declared: &Hello,
    ) -> Result<(), ExtensionError> {
        let extension = &program.name;
        let refused = |why: String| Err(ExtensionError(format!("extension {extension}{why}")));

        for name in &program.replaces {
            let own = names(&self.own.tools);

            if !own.contains(name) {
                return refused(format!(
                    " replaces {name:?}, which is no tool of rumbo's; those are {}",
                    own.join(", ")
                ));
            }

            if declared.tools.iter().all(|tool| tool.name != *name) {
                return refused(format!(
                    " replaces {name:?}, and declares no tool of that name to take its place"
                ));
            }
        }

        let mut tools = declared.tools.clone();

        tools.sort_by(|one, other| one.name.cmp(&other.name));

        for tool in tools {
            let name = tool.name.clone();

            if !named(&name, |letter| letter.is_ascii_alphanumeric()) {
                return refused(format!(
                    ": the tool name {name:?} is not one a model takes: letters, digits, _ and \
                     -, at most 64"
                ));
            }

            if !tool.schema.is_object() {
                return refused(format!(
                    ": the schema of the tool {name:?} is not a JSON Schema object, such as \
                     {{\"type\":\"object\",\"properties\":{{}}}}"
                ));
            }

            match self.tool_owners.get(&name).map(String::as_str) {
                Some(RUMBO) if program.replaces.contains(&name) => self.replaced.push(name.clone()),

                Some(RUMBO) => {
                    return refused(format!(
                        " declares the tool {name:?}, which rumbo already has; to have it take \
                         rumbo's place, set replaces={name} for it"
                    ));
                }

                Some(owner) => {
                    return refused(format!(
                        " declares the tool {name:?}, which {owner} already has; a tool has one \
                         name for the model"
                    ));
                }

                None => {}
            }

            self.tool_owners
                .insert(name, format!("the extension {extension}"));

            self.tools.push((extension.clone(), tool));
        }

        // A front end offers a function as a command, named after it.
        for function in &declared.functions {
            let name = &function.name;

            if !lower(name) || !name.starts_with(|first: char| first.is_ascii_lowercase()) {
                return refused(format!(
                    ": the function name {name:?} is not one: lowercase letters, digits, _ and \
                     -, starting with a letter, at most 64"
                ));
            }
        }

        let mut sections = declared.sections.clone();

        sections.sort();

        for name in sections {
            if !lower(&name) {
                return refused(format!(
                    ": the section name {name:?} is not one: lowercase letters, digits, _ and -, \
                     at most 64"
                ));
            }

            if let Some(owner) = self.section_owners.get(&name) {
                return refused(format!(
                    " declares the section {name:?}, which {owner} already has"
                ));
            }

            self.section_owners
                .insert(name.clone(), format!("the extension {extension}"));

            self.sections.push((extension.clone(), name));
        }

        Ok(())
    }

    /// The tools of a run in `session`: rumbo's own, without those one of
    /// the extensions took the place of, and then theirs, so one that is
    /// added or removed leaves the start of the declarations as it was.
    pub fn tools(&self, session: &str) -> Vec<Arc<dyn Tool>> {
        let own: Arc<[Arc<dyn Tool>]> = self.own.tools.clone().into();

        let kept = self
            .own
            .tools
            .iter()
            .filter(|tool| !self.replaced.contains(&tool.def().name))
            .cloned();

        let theirs = self.tools.iter().map(|(extension, def)| {
            Arc::new(ExtensionTool {
                extensions: self.extensions.clone(),
                extension: extension.clone(),
                def: def.clone(),
                session: session.to_string(),
                own: own.clone(),
            }) as Arc<dyn Tool>
        });

        kept.chain(theirs).collect()
    }

    /// Asks the extensions for their sections, all at once, as they are for
    /// a run that works in `dir`, in `session`. Once `cancel` is cancelled
    /// it waits for no more of them.
    pub async fn sections(
        &self,
        dir: &Path,
        session: &str,
        cancel: &CancellationToken,
    ) -> Vec<Told> {
        let dir = dir.display().to_string();

        let asked: Vec<_> = self
            .sections
            .iter()
            .map(|(extension, name)| {
                let asking = section(
                    self.extensions.clone(),
                    extension.clone(),
                    name.clone(),
                    dir.clone(),
                    session.to_string(),
                );

                // What was asked is cancelled when nobody waits for it.
                let mut task = tokio::task::JoinSet::new();

                task.spawn(asking);

                (name, task)
            })
            .collect();

        let mut told = Vec::new();

        for (name, mut task) in asked {
            let text = tokio::select! {
                biased;
                _ = cancel.cancelled() => None,
                said = task.join_next() => said.and_then(Result::ok).flatten(),
            };

            told.push(Told {
                name: name.clone(),
                text,
            });
        }

        told
    }
}

/// The text of a section, or nothing when the extension cannot say it, which
/// the person is told. It never fails the run: the model goes on with what
/// it was told last.
async fn section(
    extensions: Arc<Extensions>,
    extension: String,
    name: String,
    dir: String,
    session: String,
) -> Option<String> {
    let asking = async {
        let section = wire::Section {
            name: &name,
            dir: &dir,
            session: &session,
        };

        let process = extensions.process(&extension).await?;

        process.section(&section, &Nothing).await
    };

    let why = match tokio::time::timeout(SECTION_TIME, asking).await {
        Ok(Ok(text)) => return Some(bounded(text.trim())),
        Ok(Err(error)) => error.to_string(),
        Err(_) => format!("it took more than {} s", SECTION_TIME.as_secs()),
    };

    extensions.say(
        &extension,
        &format!(
            "did not say its section {name}, so the model is told what it was told last: {why}"
        ),
    );

    None
}

/// Cuts a section that is too long to send whole, at a line.
fn bounded(text: &str) -> String {
    if text.len() <= MAX_SECTION_BYTES {
        return text.to_string();
    }

    let kept = &text[..text.floor_char_boundary(MAX_SECTION_BYTES)];
    let kept = kept.rfind('\n').map_or(kept, |end| &kept[..end]);

    format!(
        "{kept}\n[cut: this is the first {} of {} bytes]",
        kept.len(),
        text.len()
    )
}

fn names(tools: &[Arc<dyn Tool>]) -> Vec<String> {
    tools.iter().map(|tool| tool.def().name).collect()
}

/// Whether `name` is made of what `letter` takes, `_` and `-`, and is as
/// long as a name can be.
fn named(name: &str, letter: impl Fn(char) -> bool) -> bool {
    (1..=64).contains(&name.len()) && name.chars().all(|each| letter(each) || "_-".contains(each))
}

fn lower(name: &str) -> bool {
    named(name, |letter| {
        letter.is_ascii_lowercase() || letter.is_ascii_digit()
    })
}
