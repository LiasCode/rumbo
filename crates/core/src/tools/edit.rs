use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use memchr::memmem;
use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::state::State;
use super::{decode, named, resolve, schema};
use crate::tool::{Tool, ToolDef, ToolError};

/// Replaces one exact piece of text in a file.
pub(crate) struct Edit {
    state: Arc<State>,
}

impl Edit {
    pub fn new(state: Arc<State>) -> Self {
        Self { state }
    }
}

#[derive(Deserialize)]
struct Input {
    #[serde(default)]
    path: String,
    #[serde(default)]
    old: String,
    #[serde(default)]
    new: String,
    all: Option<bool>,
}

#[async_trait]
impl Tool for Edit {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "edit".to_string(),
            description: "Replace text in a file. old must match the file exactly, including whitespace, and must occur once unless all is true.".to_string(),
            schema: schema(
                json!({
                    "path": {"type": "string", "description": "File path, relative to the working directory or absolute"},
                    "old": {"type": "string", "description": "Exact text to replace"},
                    "new": {"type": "string", "description": "Replacement text"},
                    "all": {"type": "boolean", "description": "Replace every occurrence instead of requiring a single one"},
                }),
                &["path", "old", "new"],
            ),
        }
    }

    async fn run(
        &self,
        dir: &Path,
        args: &str,
        _cancel: &CancellationToken,
    ) -> Result<String, ToolError> {
        let input: Input = decode(args)?;
        let path = resolve(dir, &input.path)?;

        if input.old.is_empty() {
            return Err(ToolError::new("old is empty; use write to create a file"));
        }

        if input.old == input.new {
            return Err(ToolError::new("old and new are identical"));
        }

        // The file is bytes and not text, so one that is not all UTF-8 is
        // edited like any other, and what is not replaced stays as it was.
        let content = tokio::fs::read(&path)
            .await
            .map_err(|error| named(&input.path, error))?;

        let old = input.old.as_bytes();
        let found: Vec<usize> = memmem::find_iter(&content, old).collect();

        if found.is_empty() {
            return Err(ToolError::new(format!(
                "old was not found in {}; read the file and copy the text exactly",
                input.path
            )));
        }

        if found.len() > 1 && !input.all.unwrap_or(false) {
            return Err(ToolError::new(format!(
                "old occurs {} times in {}; add surrounding lines to make it unique, or set all",
                found.len(),
                input.path
            )));
        }

        let mut edited = Vec::with_capacity(content.len());
        let mut copied = 0;

        for start in &found {
            edited.extend_from_slice(&content[copied..*start]);
            edited.extend_from_slice(input.new.as_bytes());
            copied = start + old.len();
        }

        edited.extend_from_slice(&content[copied..]);

        tokio::fs::write(&path, edited)
            .await
            .map_err(|error| named(&input.path, error))?;

        // The model read the old text and wrote the new, so it knows the
        // file.
        self.state.seen.record(&path);

        Ok(format!(
            "edited {} ({} replacement(s))",
            input.path,
            found.len()
        ))
    }
}
