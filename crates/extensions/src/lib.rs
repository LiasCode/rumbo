//! The program's side of the Agent Extension Protocol. An MCP server is
//! registered like any extension, with this adapter as its command.

mod mcp;

use std::path::PathBuf;

use rumbo_procgroup::Diagnostics;
use rumbo_serve::{Environment, Failure};
use rumbo_signin::Browser;
use tokio::io::{AsyncRead, AsyncWrite};

pub struct Place {
    pub credentials: PathBuf,
    pub environment: Environment,
    pub browser: Browser,
    pub diagnostics: Diagnostics,
}

pub async fn extend(
    place: Place,
    command: Vec<String>,
    reader: impl AsyncRead + Unpin,
    writer: impl AsyncWrite + Unpin,
) -> Result<(), Failure> {
    rumbo_serve::extend(
        |given| mcp::Adapter::start(&place, &command, given),
        reader,
        writer,
    )
    .await
}
