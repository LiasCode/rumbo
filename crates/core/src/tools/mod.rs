//! The tools the model can call. The set is deliberately small: read, write,
//! and edit work with files, and the shell runs programs, which reaches
//! everything else.

mod bash;
mod clip;
mod edit;
mod os;
mod read;
mod state;
mod write;

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::tool::{Tool, ToolError};
use bash::Bash;
use clip::clip;
use edit::Edit;
use read::Read;
use state::State;
use write::Write;

/// The tools together with what they share for as long as they are used:
/// which files the model has seen, the processes it left running, and the
/// files the tools saved for it.
#[derive(Default)]
pub struct Tools {
    state: Arc<State>,
}

impl Tools {
    pub fn new() -> Self {
        Self::default()
    }

    /// The tools in the order they are declared to the model.
    pub fn all(&self) -> Vec<Arc<dyn Tool>> {
        vec![
            Arc::new(Read::new(self.state.clone())),
            Arc::new(Write::new(self.state.clone())),
            Arc::new(Edit::new(self.state.clone())),
            Arc::new(Bash::new(self.state.clone())),
        ]
    }

    /// Bounds what a tool that is none of these puts in the conversation,
    /// as theirs is bounded: a long text keeps its beginning and its end,
    /// and says where the model can read the rest.
    pub fn clip(&self, output: &str) -> String {
        clip(output, &self.state.saved)
    }

    /// The process groups the model started in the background, each by the
    /// system's id of the process that leads it. One that ended is still
    /// among them.
    pub fn background(&self) -> Vec<u32> {
        self.state.jobs.groups()
    }

    /// Stops the processes the model started in the background and removes
    /// the files the tools saved, which those processes wrote to. It happens
    /// by itself once the set and its tools are dropped.
    pub fn close(&self) {
        self.state.close();
    }
}

fn decode<T: DeserializeOwned>(args: &str) -> Result<T, ToolError> {
    serde_json::from_str(args)
        .map_err(|error| ToolError::new(format!("invalid arguments: {error}")))
}

/// Where `path` is for a call made in `dir`, without `.` or `..` in it, so a
/// file has one name however the model writes its path.
fn resolve(dir: &Path, path: &str) -> Result<PathBuf, ToolError> {
    if path.is_empty() {
        return Err(ToolError::new("path is required"));
    }

    let mut resolved = PathBuf::new();

    for component in dir.join(path).components() {
        match component {
            Component::CurDir => {}

            Component::ParentDir => {
                // The parent of the root is the root.
                if matches!(
                    resolved.components().next_back(),
                    Some(Component::Normal(_))
                ) {
                    resolved.pop();
                }
            }

            other => resolved.push(other),
        }
    }

    Ok(resolved)
}

/// A failure of the system on `name`, which the system's message leaves out.
fn named(name: &str, error: std::io::Error) -> ToolError {
    ToolError::new(format!("{name}: {error}"))
}

/// The schema of a tool's arguments.
fn schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_resolves_to_one_name() {
        let dir = std::env::temp_dir().join("project");

        assert_eq!(
            resolve(&dir, "a/./b/../c.txt").unwrap(),
            dir.join("a").join("c.txt")
        );
        assert_eq!(
            resolve(&dir, "../other.txt").unwrap(),
            dir.with_file_name("other.txt")
        );
        assert_eq!(
            resolve(&dir, dir.join("x").to_str().unwrap()).unwrap(),
            dir.join("x")
        );
        assert!(resolve(&dir, "").is_err());
    }
}
