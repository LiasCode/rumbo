use std::sync::Arc;

use rumbo_core::CancellationToken;
use rumbo_provider::Pool;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::args::Flags;
use crate::error::Error;
use crate::signals;
use crate::start::{self, Start};

/// Starts the front end chosen and is its host until it disconnects. It
/// returns the exit code of rumbo, which is the front end's unless the
/// system ended the host.
pub async fn launch(flags: Flags) -> Result<i32, Error> {
    let mut start = start::resolve(flags, false).await?;

    let Some(frontend) = start.frontend.take() else {
        return Err(Error::said("there is no front end to start"));
    };

    let stop = CancellationToken::new();
    let watch = signals::watch(stop.clone())?;

    let (process, ends) = rumbo_frontend::start(&frontend.command).map_err(|error| {
        let program = frontend.command.first().map_or("", String::as_str);

        Error::said(format!("the front end {program:?} did not start: {error}"))
    })?;

    let served = serve_on(ends.reader, ends.writer, start, stop).await;

    match (served, watch.code()) {
        // The connection is closed, and the front end ends by itself,
        // leaving the terminal as it found it.
        (_, Some(code)) => {
            process.wait().await;

            Ok(code)
        }

        (Ok(()), None) => Ok(process.wait().await),

        // A front end that did not open the connection, or whose
        // connection broke, is stopped.
        (Err(error), None) => {
            process.kill().await;

            Err(error)
        }
    }
}

/// Is the host of the front end that started rumbo, such as an editor: the
/// protocol is on stdin and stdout.
pub async fn serve(flags: Flags) -> Result<i32, Error> {
    let start = start::resolve(flags, true).await?;

    let stop = CancellationToken::new();
    let watch = signals::watch(stop.clone())?;

    let served = serve_on(tokio::io::stdin(), tokio::io::stdout(), start, stop).await;

    match watch.code() {
        Some(code) => Ok(code),
        None => served.map(|()| 0),
    }
}

/// Is the host of the front end at the other end of `reader` and `writer`.
/// The provider is a process of its own, started when it is first needed.
async fn serve_on<R, W>(
    reader: R,
    writer: W,
    start: Start,
    stop: CancellationToken,
) -> Result<(), Error>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let provider = start.provider;

    rumbo_agent::serve(reader, writer, start.settings, stop, |diagnostics| {
        Arc::new(Pool::new(provider.command, provider.config, diagnostics))
    })
    .await?;

    Ok(())
}
