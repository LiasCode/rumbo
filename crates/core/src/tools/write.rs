use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::state::State;
use super::{decode, named, resolve, schema};
use crate::tool::{Tool, ToolDef, ToolError};

/// Creates or replaces a whole file.
pub(crate) struct Write {
    state: Arc<State>,
}

impl Write {
    pub fn new(state: Arc<State>) -> Self {
        Self { state }
    }
}

#[derive(Deserialize)]
struct Input {
    #[serde(default)]
    path: String,
    #[serde(default)]
    content: String,
}

#[async_trait]
impl Tool for Write {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "write".to_string(),
            description: "Create a file or replace its whole content. Parent directories are created. An existing file must have been read first. Use edit for changes to an existing file.".to_string(),
            schema: schema(
                json!({
                    "path": {"type": "string", "description": "File path, relative to the working directory or absolute"},
                    "content": {"type": "string", "description": "Full content of the file"},
                }),
                &["path", "content"],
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

        // Replacing a file whole discards whatever is in it, so the model
        // has to know what that is. edit needs no such rule: its exact match
        // fails by itself when the file is not what the model thinks.
        self.state.seen.overwritable(&path, &input.path)?;

        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|error| named(&input.path, error))?;
        }

        tokio::fs::write(&path, &input.content)
            .await
            .map_err(|error| named(&input.path, error))?;

        self.state.seen.record(&path);

        Ok(format!(
            "wrote {} ({} lines)",
            input.path,
            input.content.matches('\n').count() + 1
        ))
    }
}
