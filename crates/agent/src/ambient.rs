//! The little the model is told without asking: where it works, the
//! person's standing instructions, and their skills. Everything else about
//! a task the model finds out with its tools.

use std::path::{Path, PathBuf};

use rumbo_extension::Told;
use rumbo_session::Section;

use crate::skills;

/// The guides a directory can have, the first one found being its own.
const GUIDES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

/// How much of a guide is sent with every request. A longer one is cut, and
/// says where the rest is.
const MAX_GUIDE_BYTES: usize = 24_000;

/// Where what the model is told is looked for.
#[derive(Debug, Clone, Default)]
pub(crate) struct Places {
    /// The directory the session works in. Nothing above it is read.
    pub dir: PathBuf,
    /// The directory of the person's own guide and skills, which apply
    /// everywhere.
    pub user: Option<PathBuf>,
    /// The directories of the skills that come with something, such as a
    /// plugin.
    pub brought: Vec<PathBuf>,
}

impl Places {
    /// Where skills are looked for, the most specific last.
    pub fn skills(&self) -> Vec<PathBuf> {
        let mut places = self.brought.clone();

        places.extend(self.user.iter().map(|user| user.join("skills")));
        places.push(self.dir.join(".agents").join("skills"));

        places
    }
}

/// The names of the sections, which no extension can have for its own.
const ENVIRONMENT: &str = "environment";
const INSTRUCTIONS: &str = "instructions";
const SKILLS: &str = "skills";

pub(crate) fn names() -> Vec<String> {
    [ENVIRONMENT, INSTRUCTIONS, SKILLS]
        .map(str::to_string)
        .to_vec()
}

/// The sections of the ambient context, as they are now. An empty one does
/// not apply.
pub(crate) fn sections(places: &Places) -> Vec<Section> {
    let section = |name: &str, text: String| Section {
        name: name.to_string(),
        text: text.trim().to_string(),
    };

    vec![
        section(ENVIRONMENT, environment(&places.dir)),
        section(INSTRUCTIONS, instructions(places)),
        section(SKILLS, skills::find(&places.skills()).told()),
    ]
}

/// The sections the extensions said. One that could not be said stays as
/// the model knows it, so that a passing failure does not take it away.
pub(crate) fn brought(told: Vec<Told>, known: &[Section]) -> Vec<Section> {
    told.into_iter()
        .map(|told| {
            let last = || {
                let known = known.iter().find(|known| known.name == told.name);

                known.map_or_else(String::new, |known| known.text.clone())
            };

            Section {
                text: told.text.unwrap_or_else(last),
                name: told.name,
            }
        })
        .collect()
}

/// The sections of `now` that are not as `known`, the ones the model was
/// told. Only what changed is told again, so a project that stays as it is
/// costs nothing on later runs. One that is gone has no text.
pub(crate) fn changes(now: Vec<Section>, known: &[Section]) -> Vec<Section> {
    let gone: Vec<Section> = known
        .iter()
        .filter(|known| now.iter().all(|section| section.name != known.name))
        .map(|known| Section {
            name: known.name.clone(),
            text: String::new(),
        })
        .collect();

    let mut changed: Vec<Section> = now
        .into_iter()
        .filter(|section| {
            let told = known.iter().find(|known| known.name == section.name);

            section.text != told.map_or("", |told| &told.text)
        })
        .collect();

    changed.extend(gone);

    changed
}

fn environment(dir: &Path) -> String {
    format!(
        "working directory: {}\nplatform: {}/{}\ndate: {}",
        dir.display(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        chrono::Local::now().format("%Y-%m-%d")
    )
}

/// The person's guide and the one of the directory, the more specific one
/// last.
fn instructions(places: &Places) -> String {
    let dirs = places.user.iter().chain([&places.dir]);

    let guides: Vec<String> = dirs
        .filter_map(|dir| {
            GUIDES.iter().find_map(|name| {
                let path = dir.join(name);
                let raw = std::fs::read(&path).ok()?;
                let text = String::from_utf8_lossy(&raw);
                let text = text.trim();

                (!text.is_empty())
                    .then(|| format!("[{}]\n{}", path.display(), bounded(&path, text)))
            })
        })
        .collect();

    guides.join("\n\n")
}

/// Cuts a guide that is too long to send whole, at a line, and tells the
/// model to read the rest when it needs it.
fn bounded(path: &Path, text: &str) -> String {
    if text.len() <= MAX_GUIDE_BYTES {
        return text.to_string();
    }

    let kept = &text[..text.floor_char_boundary(MAX_GUIDE_BYTES)];
    let kept = kept.rfind('\n').map_or(kept, |end| &kept[..end]);

    format!(
        "{kept}\n[These instructions continue: this is the first {} of {} bytes. Read the rest of \
         {} before relying on them.]",
        kept.len(),
        text.len(),
        path.display()
    )
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn section(name: &str, text: &str) -> Section {
        Section {
            name: name.to_string(),
            text: text.to_string(),
        }
    }

    #[test]
    fn only_what_changed_is_told_again() {
        let known = [
            section("environment", "here"),
            section("instructions", "Be brief."),
            section("notes", "of something that is gone"),
        ];

        let now = || {
            vec![
                section("environment", "here"),
                section("instructions", ""),
                section("skills", ""),
            ]
        };

        assert_eq!(
            changes(now(), &known),
            [section("instructions", ""), section("notes", "")]
        );
        assert_eq!(changes(now(), &[]), [section("environment", "here")]);
    }

    #[test]
    fn a_section_an_extension_could_not_say_stays_as_it_was() {
        let told = |name: &str, text: Option<&str>| Told {
            name: name.to_string(),
            text: text.map(str::to_string),
        };

        let known = [section("notes", "old"), section("board", "gone by now")];

        let now = brought(
            vec![
                told("notes", None),
                told("board", Some("")),
                told("tasks", None),
                told("mail", Some("one")),
            ],
            &known,
        );

        assert_eq!(
            changes(now, &known),
            [section("board", ""), section("mail", "one")]
        );
    }

    #[test]
    fn the_guides_of_the_person_and_of_the_directory_are_told() {
        let root = tempfile::tempdir().unwrap();

        let places = Places {
            dir: root.path().join("project"),
            user: Some(root.path().join("user")),
            brought: Vec::new(),
        };

        let user = root.path().join("user");

        fs::create_dir_all(&places.dir).unwrap();
        fs::create_dir_all(&user).unwrap();

        assert_eq!(sections(&places)[1], section("instructions", ""));

        // An empty guide is none, and a directory has one.
        fs::write(user.join("AGENTS.md"), " \n").unwrap();
        fs::write(user.join("CLAUDE.md"), "Be brief.\n").unwrap();
        fs::write(places.dir.join("AGENTS.md"), "Use tabs.").unwrap();
        fs::write(places.dir.join("CLAUDE.md"), "not read").unwrap();

        assert_eq!(
            sections(&places)[1].text,
            format!(
                "[{}]\nBe brief.\n\n[{}]\nUse tabs.",
                user.join("CLAUDE.md").display(),
                places.dir.join("AGENTS.md").display()
            )
        );

        // A long one is cut where a line ends.
        fs::write(places.dir.join("AGENTS.md"), "ñandú\n".repeat(5_000)).unwrap();

        let told = sections(&places)[1].text.clone();

        assert!(told.len() < MAX_GUIDE_BYTES + 1_000);
        assert!(told.contains("ñandú\n[These instructions continue: this is the first "));
    }
}
