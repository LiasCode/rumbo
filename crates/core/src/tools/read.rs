use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::os::SHELL;
use super::state::State;
use super::{decode, named, resolve, schema};
use crate::tool::{Tool, ToolDef, ToolError};

/// The window a call returns when it gives no limit.
const READ_LINES: usize = 500;

/// What bounds a window whatever limit is asked for.
const MAX_READ_LINES: usize = 2_000;
const MAX_READ_BYTES: usize = 50_000;

/// Returns the content of a file as text, in windows when it is large. It
/// reads every file the same way, whatever kind it is.
pub(crate) struct Read {
    state: Arc<State>,
}

impl Read {
    pub fn new(state: Arc<State>) -> Self {
        Self { state }
    }
}

#[derive(Deserialize)]
struct Input {
    #[serde(default)]
    path: String,
    offset: Option<i64>,
    limit: Option<i64>,
}

#[async_trait]
impl Tool for Read {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "read".to_string(),
            description: format!(
                "Read a file as text. Returns {READ_LINES} lines per call unless limit says otherwise; pass offset (1-based line) to read further. For a large file, search with {} first and read only the part you need.",
                SHELL.name
            ),
            schema: schema(
                json!({
                    "path": {"type": "string", "description": "File path, relative to the working directory or absolute"},
                    "offset": {"type": "integer", "description": "First line to read, starting at 1"},
                    "limit": {"type": "integer", "description": "Maximum number of lines to read"},
                }),
                &["path"],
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

        let raw = tokio::fs::read(&path)
            .await
            .map_err(|error| named(&input.path, error))?;

        let content = String::from_utf8_lossy(&raw);
        let lines: Vec<&str> = content
            .strip_suffix('\n')
            .unwrap_or(&content)
            .split('\n')
            .collect();

        let total = lines.len();
        let offset = input.offset.unwrap_or(1).max(1);
        let start = usize::try_from(offset - 1).unwrap_or(usize::MAX);

        if start >= total {
            return Err(ToolError::new(format!(
                "offset {offset} is past the end of the file ({total} lines)"
            )));
        }

        let limit = match input.limit {
            Some(limit) if limit > 0 => usize::try_from(limit)
                .unwrap_or(usize::MAX)
                .min(MAX_READ_LINES),
            _ => READ_LINES,
        };

        let mut end = start;
        let mut size = 0;

        while end < total && end - start < limit {
            // A line counts with the break that ends it.
            let line = lines[end].len() + 1;

            if size + line > MAX_READ_BYTES {
                break;
            }

            size += line;
            end += 1;
        }

        if end == start {
            return Err(ToolError::new(format!(
                "line {} is longer than {MAX_READ_BYTES} bytes; inspect it with {} instead",
                start + 1,
                SHELL.name
            )));
        }

        self.state.seen.record(&path);

        let mut text = lines[start..end].join("\n");

        if end < total {
            text.push_str(&format!(
                "\n[lines {}-{end} of {total}; continue with offset {}]",
                start + 1,
                end + 1
            ));
        }

        Ok(text)
    }
}
