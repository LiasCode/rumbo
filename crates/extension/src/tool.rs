use std::sync::Arc;

use async_trait::async_trait;
use rumbo_core::{Image, Output, Tool, ToolDef, ToolError, Work};
use serde_json::value::RawValue;

use crate::extensions::Extensions;
use crate::host::InCall;
use crate::picture;
use crate::wire;

/// A tool of an extension, as the loop sees it. It names its extension and
/// does not hold the process, so a call reaches the one there is when it is
/// made.
pub(crate) struct ExtensionTool {
    pub extensions: Arc<Extensions>,
    pub extension: String,
    pub def: ToolDef,
    /// The session the run works in.
    pub session: String,
    /// Rumbo's own tools, which the extension can call meanwhile.
    pub own: Arc<[Arc<dyn Tool>]>,
}

#[async_trait]
impl Tool for ExtensionTool {
    fn def(&self) -> ToolDef {
        self.def.clone()
    }

    async fn run(&self, work: &Work<'_>, args: &str) -> Result<Output, ToolError> {
        let args: &RawValue = serde_json::from_str(args)
            .map_err(|error| ToolError::new(format!("invalid arguments: {error}")))?;

        let process = self
            .extensions
            .process(&self.extension)
            .await
            .map_err(|error| ToolError::new(error.to_string()))?;

        let call = wire::Call {
            name: &self.def.name,
            args,
            dir: &work.dir.display().to_string(),
            session: &self.session,
        };

        let host = InCall {
            work,
            own: &self.own,
        };

        let called = tokio::select! {
            called = process.call(&call, &host) => called.map_err(|error| {
                ToolError::new(format!("the extension {}: {error}", self.extension))
            })?,

            _ = work.cancel.cancelled() => return Err(ToolError::new("cancelled")),
        };

        let text = (self.extensions.clip)(&called.text);

        if called.is_error {
            return Err(ToolError::new(text));
        }

        Ok(shown(text, called.images).await)
    }
}

/// The result of a call with its images as the model can be shown them. The
/// text says what each is, for a model that cannot see it.
async fn shown(mut text: String, given: Vec<Image>) -> Output {
    let mut images = Vec::new();

    for (index, image) in given.into_iter().enumerate() {
        // A large image takes a while to make smaller.
        let prepared = tokio::task::spawn_blocking(|| picture::prepare(image)).await;
        let number = index + 1;

        let about = match prepared {
            Ok(Ok((image, about))) => {
                images.push(image);

                format!("[image {number}: {about}]")
            }
            Ok(Err(why)) => format!("[image {number} could not be shown: {why}]"),
            Err(_) => format!("[image {number} could not be shown]"),
        };

        if !text.is_empty() {
            text.push('\n');
        }

        text.push_str(&about);
    }

    Output { text, images }
}
