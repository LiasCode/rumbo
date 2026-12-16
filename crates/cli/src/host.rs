use std::io::IsTerminal;
use std::sync::Arc;

use rumbo_core::CancellationToken;
use rumbo_plain::Terminal;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::args::Flags;
use crate::error::Error;
use crate::programs::{BuiltIn, Frontend, Program};
use crate::signals::{self, Ended, Interrupts};
use crate::start::{self, Start};

/// Is the host of the front end chosen until it disconnects. It returns
/// the exit code of rumbo, which is the front end's unless the system
/// ended the host.
pub async fn launch(flags: Flags) -> Result<i32, Error> {
    let mut start = start::resolve(flags, false).await?;

    let Some(frontend) = start.frontend.take() else {
        return Err(Error::said("there is no front end to start"));
    };

    let stop = CancellationToken::new();
    let (ended, interrupts) = signals::watch(stop.clone())?;

    match frontend {
        Frontend::BuiltIn { which, .. } => built_in(which, start, stop, &ended, interrupts).await,

        Frontend::Program(program) => attached(&program, start, stop, &ended).await,
    }
}

/// Starts a front end that is a program of its own, and is its host.
async fn attached(
    frontend: &Program,
    mut start: Start,
    stop: CancellationToken,
    ended: &Ended,
) -> Result<i32, Error> {
    let (process, ends) = rumbo_frontend::start(&frontend.command).map_err(|error| {
        let program = frontend.command.first().map_or("", String::as_str);

        Error::said(format!("the front end {program:?} did not start: {error}"))
    })?;

    start.settings.frontend_pid = process.pid();

    let served = serve_on(ends.reader, ends.writer, start, stop).await;

    match (served, ended.code()) {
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

/// How much of what one end of the protocol wrote waits for the other to
/// read it, when both ends are in this program.
const BETWEEN: usize = 1 << 16;

/// Is the host of a front end rumbo comes with. It is part of this
/// program, and still a front end like any other: the two speak the
/// protocol, over a stream that never leaves the process.
async fn built_in(
    which: BuiltIn,
    start: Start,
    stop: CancellationToken,
    ended: &Ended,
    interrupts: Interrupts,
) -> Result<i32, Error> {
    let (hosts, front_end) = tokio::io::duplex(BETWEEN);
    let (host_reads, host_writes) = tokio::io::split(hosts);
    let (reads, writes) = tokio::io::split(front_end);

    let shown = async {
        match which {
            BuiltIn::Plain => {
                let terminal = Terminal {
                    input: tokio::io::stdin(),
                    interactive: std::io::stdin().is_terminal(),
                    out: tokio::io::stdout(),
                    status: tokio::io::stderr(),
                    interrupts,
                };

                rumbo_plain::run(reads, writes, terminal).await
            }

            // It hears the terminal's interrupt as any other key.
            BuiltIn::Tui => rumbo_tui::attach(reads, writes).await,
        }
    };

    // Each ends when the other goes away, so both are waited for.
    let (served, shown) = tokio::join!(serve_on(host_reads, host_writes, start, stop), shown);

    if let Some(code) = ended.code() {
        return Ok(code);
    }

    match (served, shown) {
        (Ok(()), Ok(code)) => Ok(code),

        // A front end that only saw its host go away has nothing to add
        // to why the host did.
        (Err(error), Ok(_) | Err(rumbo_plain::Error::Closed)) => Err(error),
        (_, Err(error)) => Err(Error::said(error.to_string())),
    }
}

/// Is the host of the front end that started rumbo, such as an editor: the
/// protocol is on stdin and stdout.
pub async fn serve(flags: Flags) -> Result<i32, Error> {
    let start = start::resolve(flags, true).await?;

    let stop = CancellationToken::new();
    let (ended, _interrupts) = signals::watch(stop.clone())?;

    let served = serve_on(tokio::io::stdin(), tokio::io::stdout(), start, stop).await;

    match ended.code() {
        Some(code) => Ok(code),
        None => served.map(|()| 0),
    }
}

/// Is the host of the front end at the other end of `reader` and `writer`.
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
    let chosen = Arc::new(start.chosen);

    rumbo_agent::serve(reader, writer, start.settings, stop, chosen).await?;

    Ok(())
}
