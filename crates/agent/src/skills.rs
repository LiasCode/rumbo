//! The skills that apply in a directory. A skill is what a person wrote
//! down about one kind of task, in the Agent Skills format
//! (<https://agentskills.io>): a directory with a SKILL.md, whose
//! frontmatter names it and says what it is for. Only that is sent with
//! every request; the model reads the rest when a task needs it.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;

const FILE: &str = "SKILL.md";

/// Opens the section, so the model knows what the list is for.
const INTRO: &str = "Each skill below holds instructions for one kind of task. When the task, or part of it, is one a skill describes, read its SKILL.md before doing that part, and follow it. Paths in a skill are relative to the directory of its SKILL.md.";

/// What one skill adds to every request at most, which is the longest
/// description the format allows.
const MAX_DESCRIPTION_BYTES: usize = 1024;

/// A skill the model is told of.
#[derive(Debug, Clone, PartialEq)]
struct Skill {
    name: String,
    description: String,
    /// Its SKILL.md.
    path: PathBuf,
}

/// A skill the model is not told of, and why.
#[derive(Debug, Clone, PartialEq)]
struct LeftOut {
    /// Its SKILL.md, or the directory that has none.
    path: PathBuf,
    reason: String,
}

/// The skills found in the places they are looked for.
#[derive(Debug, Default)]
pub struct Skills {
    places: Vec<PathBuf>,
    /// By name, so they read the same until one changes.
    found: BTreeMap<String, Skill>,
    /// In the order they were met.
    left: Vec<LeftOut>,
}

/// Finds the skills in `places`, the most specific last: a skill replaces
/// one of the same name in a place before its own.
pub fn find(places: &[PathBuf]) -> Skills {
    let mut skills = Skills {
        places: places.to_vec(),
        ..Skills::default()
    };

    for place in places {
        for (path, read) in read(place) {
            let skill = match read {
                Ok(skill) => skill,
                Err(reason) => {
                    skills.left.push(LeftOut { path, reason });

                    continue;
                }
            };

            if let Some(earlier) = skills.found.insert(skill.name.clone(), skill) {
                skills.left.push(LeftOut {
                    path: earlier.path,
                    reason: format!("replaced by {}, a skill of the same name", path.display()),
                });
            }
        }
    }

    skills
}

impl Skills {
    /// The names of those the model is told of.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.found.keys().map(String::as_str)
    }

    /// What the model is told of them, which is nothing when there are none.
    pub fn told(&self) -> String {
        if self.found.is_empty() {
            return String::new();
        }

        let mut parts = vec![INTRO.to_string()];

        parts.extend(self.found.values().map(|skill| {
            format!(
                "[{}]\n{}: {}",
                skill.path.display(),
                skill.name,
                skill.description
            )
        }));

        parts.join("\n\n")
    }

    /// What a person is told of them: those the model is told of, and those
    /// left out, with why.
    pub fn shown(&self) -> String {
        let mut lines = Vec::new();

        if self.found.is_empty() {
            lines.push(
                "no skills here. A skill is a directory with a SKILL.md, in one of:".to_string(),
            );

            lines.extend(
                self.places
                    .iter()
                    .map(|place| format!("  {}", place.display())),
            );
        } else {
            lines.push("the model is told of these skills:".to_string());

            for skill in self.found.values() {
                let about: Vec<&str> = skill.description.split_whitespace().collect();

                lines.push(format!("  {}: {}", skill.name, about.join(" ")));
                lines.push(format!("    {}", skill.path.display()));
            }
        }

        if !self.left.is_empty() {
            lines.push("left out:".to_string());

            for left in &self.left {
                lines.push(format!("  {}", left.path.display()));
                lines.push(format!("    {}", left.reason));
            }
        }

        lines.join("\n")
    }
}

/// Reads the skills in a directory, each in a directory of its own, in the
/// order of their names. A place that is not there has none.
fn read(place: &Path) -> Vec<(PathBuf, Result<Skill, String>)> {
    let Ok(entries) = std::fs::read_dir(place) else {
        return Vec::new();
    };

    // This follows a link, so a skill linked from elsewhere counts.
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.is_dir())
        .collect();

    dirs.sort();

    dirs.into_iter()
        .map(|dir| {
            let path = dir.join(FILE);

            let raw = match std::fs::read(&path) {
                Ok(raw) => raw,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return (dir, Err(format!("it has no {FILE}")));
                }
                Err(error) => return (path, Err(format!("it cannot be read: {error}"))),
            };

            let named = dir.file_name().unwrap_or_default().to_string_lossy();

            let skill = parse(&String::from_utf8_lossy(&raw), &named).map(|skill| Skill {
                path: path.clone(),
                ..skill
            });

            (path, skill)
        })
        .collect()
}

/// What rumbo reads of a frontmatter.
#[derive(Deserialize)]
struct Meta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

/// Reads the frontmatter of a SKILL.md in the directory called `named`, or
/// says why the skill is left out. One that does not say what it is for is,
/// since the model could not tell when to use it.
fn parse(text: &str, named: &str) -> Result<Skill, String> {
    let front = frontmatter(text)?;

    // Many skills leave a value with a colon in it without quotes, which
    // YAML takes for something else: such values are quoted and read again.
    // What is wrong is said of the file as it is.
    let meta: Meta = serde_saphyr::from_str(&front)
        .or_else(|error| serde_saphyr::from_str(&quoted(&front)).map_err(|_| error))
        .map_err(|error| {
            let why = error.to_string();

            format!(
                "its frontmatter cannot be read: {}",
                why.lines().next().unwrap_or_default()
            )
        })?;

    let given = |value: Option<String>| {
        value
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };

    let description = given(meta.description)
        .ok_or("its frontmatter has no description, which says when to use it")?;

    Ok(Skill {
        name: given(meta.name).unwrap_or_else(|| named.to_string()),
        description: shortened(description),
        path: PathBuf::new(),
    })
}

/// The YAML that opens a SKILL.md, between its first two `---` lines. The
/// first is kept, so the lines YAML speaks of are those of the file.
fn frontmatter(text: &str) -> Result<String, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    let is_mark = |line: &str| line.trim_end() == "---";

    if !lines.next().is_some_and(is_mark) {
        return Err("it does not open with a frontmatter between --- lines".to_string());
    }

    let mut front = vec!["---"];

    for line in lines {
        if is_mark(line) {
            return Ok(front.join("\n"));
        }

        front.push(line);
    }

    Err("its frontmatter has no closing --- line".to_string())
}

/// Quotes each value at the top level that is written without quotes and
/// holds a colon YAML reads as a mapping. The indented lines that go on with
/// such a value are joined to it with spaces, as YAML folds them.
fn quoted(front: &str) -> String {
    let mut out = Vec::new();
    let mut lines = front.lines().peekable();

    while let Some(line) = lines.next() {
        let broken = line
            .split_once(": ")
            .map(|(key, value)| (key, value.trim()))
            .filter(|(key, value)| is_plain_key(key) && needs_quotes(value));

        let Some((key, value)) = broken else {
            out.push(line.to_string());

            continue;
        };

        let mut value = value.to_string();

        while let Some(more) = lines.next_if(|line| continues(line)) {
            value.push(' ');
            value.push_str(more.trim());
        }

        // A string in JSON is one in YAML, too.
        out.push(format!("{key}: {}", serde_json::Value::from(value)));
    }

    out.join("\n")
}

fn is_plain_key(key: &str) -> bool {
    !key.is_empty() && !key.contains([' ', '\t', '"', '\'', '#'])
}

fn needs_quotes(value: &str) -> bool {
    let is_plain = !value.starts_with([
        '"', '\'', '|', '>', '[', '{', '&', '*', '!', '%', '@', '`', '#',
    ]);

    is_plain && (value.contains(": ") || value.ends_with(':'))
}

/// Whether a line goes on with the value before it.
fn continues(line: &str) -> bool {
    !line.trim().is_empty() && line.starts_with([' ', '\t'])
}

/// Cuts a description longer than the format allows. The whole of it is in
/// the SKILL.md.
fn shortened(description: String) -> String {
    if description.len() <= MAX_DESCRIPTION_BYTES {
        return description;
    }

    let kept = &description[..description.floor_char_boundary(MAX_DESCRIPTION_BYTES)];

    format!("{}…", kept.trim_end())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_skill_says_what_it_is_for_or_is_left_out() {
        let read = |text: &str| parse(text, "dir").map(|skill| (skill.name, skill.description));

        let is = |name: &str, about: &str| Ok((name.to_string(), about.to_string()));

        assert_eq!(
            read("---\nname: pdf\ndescription: Read PDFs\nlicense: MIT\n---\nText"),
            is("pdf", "Read PDFs")
        );
        assert_eq!(
            read("\u{feff}---\r\ndescription: >\r\n  Two\r\n  lines\r\n---\r\n"),
            is("dir", "Two lines")
        );

        // A colon where YAML does not take one.
        assert_eq!(
            read("---\nname: a\ndescription: Use it for: this\n  and that\n---\n"),
            is("a", "Use it for: this and that")
        );

        assert_eq!(
            read("Text").unwrap_err(),
            "it does not open with a frontmatter between --- lines"
        );
        assert_eq!(
            read("---\nname: a\n").unwrap_err(),
            "its frontmatter has no closing --- line"
        );
        assert_eq!(
            read("---\nname: a\n---\n").unwrap_err(),
            "its frontmatter has no description, which says when to use it"
        );
        assert!(
            read("---\ndescription: [a\n---\n")
                .unwrap_err()
                .starts_with("its frontmatter cannot be read: ")
        );

        let long = format!("---\ndescription: {}\n---\n", "ñ".repeat(900));

        assert_eq!(read(&long).unwrap().1, format!("{}…", "ñ".repeat(512)));
    }

    #[test]
    fn a_skill_of_a_more_specific_place_replaces_another() {
        let root = tempfile::tempdir().unwrap();
        let place = |name: &str| root.path().join(name);

        let write = |place: &Path, skill: &str, about: &str| {
            fs::create_dir_all(place.join(skill)).unwrap();
            fs::write(
                place.join(skill).join(FILE),
                format!("---\ndescription: {about}\n---\n"),
            )
            .unwrap();
        };

        let places = [place("plugin"), place("user"), place("project")];

        assert_eq!(find(&places).told(), "");
        assert!(find(&places).shown().starts_with("no skills here."));

        write(&places[0], "review", "of the plugin");
        write(&places[0], "deploy", "to the server");
        write(&places[2], "review", "of the project");
        fs::create_dir_all(places[1].join("empty")).unwrap();

        let skills = find(&places);
        let deploy = places[0].join("deploy").join(FILE);
        let review = places[2].join("review").join(FILE);

        assert_eq!(
            skills.told(),
            format!(
                "{INTRO}\n\n[{}]\ndeploy: to the server\n\n[{}]\nreview: of the project",
                deploy.display(),
                review.display()
            )
        );

        assert_eq!(
            skills.shown(),
            format!(
                "the model is told of these skills:\n  deploy: to the server\n    {}\n  review: of \
                 the project\n    {}\nleft out:\n  {}\n    it has no SKILL.md\n  {}\n    replaced \
                 by {}, a skill of the same name",
                deploy.display(),
                review.display(),
                places[1].join("empty").display(),
                places[0].join("review").join(FILE).display(),
                review.display()
            )
        );
    }
}
