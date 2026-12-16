use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::failure::Failure;
use crate::server::{Caller, Request, Server, write};
use crate::wire::{self, Call, Called, Declared};

/// What an extension does with the requests of the host, once it started.
#[async_trait]
pub trait Extension: Send + Sync + 'static {
    /// Runs one of the tools it declares, for the model.
    async fn call(&self, call: Call, caller: &Caller) -> Result<Called, Failure>;

    /// Calls one of the functions it declares, which can talk with the
    /// person meanwhile.
    async fn invoke(
        &self,
        name: &str,
        params: Option<Value>,
        caller: &Caller,
    ) -> Result<Value, Failure>;

    /// Ends, with why, once it can answer nothing more, as when what it
    /// speaks to has gone. The host starts it again when it needs it.
    async fn over(&self) -> Failure;

    /// Lets go of what it holds, once nothing more is asked of it.
    async fn close(&self);
}

/// What the host gives an extension to start with.
#[derive(Debug, Clone)]
pub struct Given {
    /// What the user registered it as.
    pub name: String,
    pub config: Option<Value>,
}

/// Serves an extension to the host that writes `reader` and reads `writer`,
/// until it says to shut down, closes the connection, or the extension is
/// over, which is a failure. `start` makes the extension, and can take its
/// time: the host can have it shut down meanwhile.
pub async fn extend<E, F, R, W>(
    start: impl Fn(Given) -> F,
    reader: R,
    writer: W,
) -> Result<(), Failure>
where
    E: Extension,
    F: Future<Output = Result<(E, Declared), Failure>>,
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let (server, lines) = Server::new(reader);
    let (served, ()) = tokio::join!(answer(start, server), write(writer, lines));

    served
}

async fn answer<E, F, R>(start: impl Fn(Given) -> F, mut server: Server<R>) -> Result<(), Failure>
where
    E: Extension,
    F: Future<Output = Result<(E, Declared), Failure>>,
    R: AsyncRead + Unpin,
{
    let Some(extension) = started(start, &mut server).await? else {
        return Ok(());
    };

    let served = work(&extension, &mut server).await;

    extension.close().await;

    served
}

/// Waits until the extension started, or nothing when the host is done with
/// it before. One that could not start says why, and can be told to again.
async fn started<E, F, R>(
    start: impl Fn(Given) -> F,
    server: &mut Server<R>,
) -> Result<Option<Arc<E>>, Failure>
where
    F: Future<Output = Result<(E, Declared), Failure>>,
    R: AsyncRead + Unpin,
{
    while let Some(request) = server.next().await? {
        if request.method != wire::INITIALIZE {
            server.reply::<()>(request.id, Err(request.early()));

            continue;
        }

        let given: wire::Initialize = match request.params() {
            Ok(given) => given,

            Err(failure) => {
                server.reply::<()>(request.id, Err(failure));

                continue;
            }
        };

        let starting = start(Given {
            name: given.name,
            config: given.config,
        });

        tokio::pin!(starting);

        let outcome = loop {
            tokio::select! {
                biased;

                early = server.next() => match early? {
                    Some(early) => server.reply::<()>(early.id, Err(early.early())),
                    None => return Ok(None),
                },

                outcome = &mut starting => break outcome,
            }
        };

        match outcome {
            Ok((extension, declared)) => {
                server.reply(request.id, Ok(wire::Extended::from(declared)));

                return Ok(Some(Arc::new(extension)));
            }

            Err(failure) => server.reply::<()>(request.id, Err(failure)),
        }
    }

    Ok(None)
}

async fn work<E, R>(extension: &Arc<E>, server: &mut Server<R>) -> Result<(), Failure>
where
    E: Extension,
    R: AsyncRead + Unpin,
{
    loop {
        let request = tokio::select! {
            request = server.next() => request?,

            why = extension.over() => {
                server.finish().await;

                return Err(why);
            }
        };

        let Some(request) = request else {
            return Ok(());
        };

        if let Err(failure) = run(&request, extension.clone(), server) {
            server.reply::<()>(request.id, Err(failure));
        }
    }
}

/// Starts to work on a request, or says why it cannot be.
fn run<E, R>(request: &Request, extension: Arc<E>, server: &mut Server<R>) -> Result<(), Failure>
where
    E: Extension,
    R: AsyncRead + Unpin,
{
    let caller = server.caller(request.id);

    match request.method.as_str() {
        wire::CALL => {
            let call: Call = request.params()?;

            server.start(
                request.id,
                async move { extension.call(call, &caller).await },
            );
        }

        wire::INVOKE => {
            let wire::Invoke { name, params } = request.params()?;

            server.start(request.id, async move {
                extension.invoke(&name, params, &caller).await
            });
        }

        _ => return Err(request.unknown()),
    }

    Ok(())
}
