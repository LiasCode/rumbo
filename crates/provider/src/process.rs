use std::sync::Arc;

use async_trait::async_trait;
use rumbo_core::OnText;
use rumbo_procgroup::{Diagnostics, Piped, kill, piped};
use serde_json::Value;
use serde_json::value::RawValue;
use tokio::task::JoinHandle;

use crate::connection::{Connection, Ending, GRACE};
use crate::provider::{CompleteParams, Completion, Dialog, Provider, ProviderError};
use crate::wire::{self, Description, Listing, WireBlock, WireMessage};

/// A provider process, spoken to over its stdin and stdout. It answers one
/// request at a time; a [`crate::Pool`] keeps as many as the requests that
/// run at once need.
pub struct Process {
    connection: Connection,
    pid: u32,
    /// Ends when the process has gone.
    ended: JoinHandle<()>,
}

impl Process {
    /// Starts `command` as a provider and opens the connection with it,
    /// giving it `config`, which is the provider's to understand.
    pub async fn start(
        command: &[String],
        config: Option<&Value>,
        diagnostics: Diagnostics,
    ) -> Result<Self, ProviderError> {
        let Some((program, args)) = command.split_first() else {
            return Err(ProviderError::Failed(
                "provider command is empty".to_string(),
            ));
        };

        let Piped {
            mut child,
            pid,
            stdin,
            stdout,
        } = piped(program, args, diagnostics).map_err(|error| {
            ProviderError::Failed(format!("start provider {program:?}: {error}"))
        })?;

        let (connection, served) = match Connection::open(stdout, stdin, config).await {
            Ok(opened) => opened,
            Err(error) => {
                kill(pid);

                return Err(error);
            }
        };

        let ended = tokio::spawn(async move {
            // A provider that was asked to shut down gets a moment to do
            // it. One that stopped answering gets none.
            let leaving = matches!(served.await, Ok(Ending::Shutdown));

            if !leaving || tokio::time::timeout(GRACE, child.wait()).await.is_err() {
                kill(pid);
            }

            let _ = child.wait().await;
        });

        Ok(Self {
            connection,
            pid,
            ended,
        })
    }

    /// The name the provider gave itself.
    pub fn name(&self) -> &str {
        &self.connection.hello().name
    }

    /// What the provider said can be chosen and asked of it.
    pub fn description(&self) -> &Description {
        &self.connection.hello().description
    }

    /// The configuration the provider said is in force, with its own
    /// default for every field it was not given. A provider that says
    /// nothing of it leaves it empty.
    pub fn config(&self) -> Option<&Value> {
        self.connection.hello().config.as_ref()
    }

    /// Calls the function `name` of the provider, one of those that list the
    /// values of something. Nobody is there to talk with it: what it says is
    /// dropped, and what it asks is declined.
    pub async fn list(&self, name: &str) -> Result<Vec<Listing>, ProviderError> {
        let invoke = wire::Invoke { name, params: None };

        let listed: wire::Listed = self
            .connection
            .call(wire::INVOKE, &invoke, &mut |_: &str| {}, None)
            .await?;

        Ok(listed.values)
    }

    /// Calls the function `name` of the provider with `params`, and returns
    /// what it answers, unread. It talks with the person through `dialog`,
    /// and takes as long as they do. Dropping the future gives it up.
    pub async fn invoke(
        &self,
        name: &str,
        params: Option<&RawValue>,
        dialog: Arc<dyn Dialog>,
    ) -> Result<Box<RawValue>, ProviderError> {
        let invoke = wire::Invoke { name, params };

        self.connection
            .call(
                wire::INVOKE,
                &invoke,
                &mut |text: &str| dialog.say(text),
                Some(dialog.clone()),
            )
            .await
    }

    /// The system's id of the process.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Whether the process has gone, or stopped answering.
    pub fn exited(&self) -> bool {
        self.connection.is_over()
    }

    /// Asks the provider to shut down, waits for it to go, and stops it if
    /// it does not. Dropping the process does the same without waiting.
    pub async fn close(self) {
        drop(self.connection);

        let _ = self.ended.await;
    }
}

#[async_trait]
impl Provider for Process {
    async fn complete(
        &self,
        params: CompleteParams<'_>,
        on_text: &mut OnText<'_>,
    ) -> Result<Completion, ProviderError> {
        let request = wire::Complete {
            model: params.model,
            system: params.system,
            messages: params.messages.iter().map(WireMessage::from).collect(),
            tools: params.tools,
            max_tokens: params.max_tokens,
            options: params.options,
        };

        let completed: wire::Completed = self
            .connection
            .call(wire::COMPLETE, &request, on_text, None)
            .await?;

        Ok(Completion {
            content: completed
                .message
                .content
                .into_iter()
                .filter_map(WireBlock::into_block)
                .collect(),
            stop: wire::stop(&completed.stop),
            usage: completed.usage,
            context_window: completed.context_window,
        })
    }
}
