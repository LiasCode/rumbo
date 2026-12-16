use std::sync::Arc;

use rumbo_core::CancellationToken;
use rumbo_procgroup::{Diagnostics, Piped, kill, piped};
use serde::Serialize;
use serde_json::value::RawValue;

use crate::connection::{Connection, ExtensionError, GRACE, Hello};
use crate::extensions::Program;
use crate::host::Host;
use crate::wire;

/// An extension's process, spoken to over its stdin and stdout. One serves
/// the harness while it lasts, so what it holds, such as a connection,
/// lasts from one call to the next.
pub(crate) struct Process {
    connection: Arc<Connection>,
    pid: u32,
    /// Cancelled to have the extension shut down.
    leave: CancellationToken,
    /// Cancelled when the process has gone.
    gone: CancellationToken,
}

impl Process {
    /// Starts an extension and opens the connection with it.
    pub async fn start(
        program: &Program,
        diagnostics: Diagnostics,
    ) -> Result<Self, ExtensionError> {
        let Some((command, args)) = program.command.split_first() else {
            return Err(ExtensionError("extension command is empty".to_string()));
        };

        let Piped {
            mut child,
            pid,
            stdin,
            stdout,
        } = piped(command, args, diagnostics)
            .map_err(|error| ExtensionError(format!("start extension {command:?}: {error}")))?;

        let opened = Connection::open(stdout, stdin, &program.name, program.config.as_ref()).await;

        let connection = match opened {
            Ok(connection) => Arc::new(connection),
            Err(error) => {
                kill(pid);

                return Err(error);
            }
        };

        let process = Self {
            connection: connection.clone(),
            pid,
            leave: CancellationToken::new(),
            gone: CancellationToken::new(),
        };

        let (leave, gone) = (process.leave.clone(), process.gone.clone());

        tokio::spawn(async move {
            // An extension that is asked to shut down gets a moment to do
            // it. One that went away by itself leaves nothing running.
            let leaving = tokio::select! {
                _ = leave.cancelled() => true,
                _ = connection.over().cancelled() => false,
            };

            if leaving {
                connection.shutdown().await;
            }

            if !leaving || tokio::time::timeout(GRACE, child.wait()).await.is_err() {
                kill(pid);
            }

            let _ = child.wait().await;

            gone.cancel();
        });

        Ok(process)
    }

    /// What the extension declared when it started.
    pub fn declared(&self) -> &Hello {
        self.connection.hello()
    }

    /// Runs a tool of the extension.
    pub async fn call(
        &self,
        call: &wire::Call<'_>,
        host: &dyn Host,
    ) -> Result<wire::Called, ExtensionError> {
        self.connection.request(wire::CALL, call, host).await
    }

    /// Asks for the text of a section.
    pub async fn section(
        &self,
        section: &wire::Section<'_>,
        host: &dyn Host,
    ) -> Result<String, ExtensionError> {
        let told: wire::Told = self
            .connection
            .request(wire::SECTION, section, host)
            .await?;

        Ok(told.text)
    }

    /// Calls a function of the extension, and returns what it answers,
    /// unread.
    pub async fn invoke(
        &self,
        name: &str,
        params: Option<&RawValue>,
        host: &dyn Host,
    ) -> Result<Box<RawValue>, ExtensionError> {
        self.connection
            .request(wire::INVOKE, &wire::Invoke { name, params }, host)
            .await
    }

    /// Tells the extension an event, when it asked for those of its kind.
    pub fn tell(&self, kind: &str, event: &impl Serialize) {
        self.connection.tell(kind, event);
    }

    /// The system's id of the process.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Whether the process has gone, or stopped answering.
    pub fn exited(&self) -> bool {
        self.connection.over().is_cancelled()
    }

    /// Whether the extension said that what it declared has changed.
    pub fn is_stale(&self) -> bool {
        self.connection.is_stale()
    }

    /// Asks the extension to shut down, and stops it if it does not go.
    /// Dropping the process does the same.
    pub fn leave(&self) {
        self.leave.cancel();
    }

    /// Waits until the process has gone.
    pub async fn gone(&self) {
        self.gone.cancelled().await;
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.leave();
    }
}
