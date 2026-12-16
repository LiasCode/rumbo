use std::io;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::failure::Failure;
use crate::server::{Caller, Request, Server, write};
use crate::wire::{self, Complete, Completed, Description};

/// What a provider does with the requests of the host, once it started.
#[async_trait]
pub trait Provider: Send + Sync + 'static {
    /// Answers a conversation, saying the text of the answer as it comes.
    async fn complete(&self, params: Complete, caller: &Caller) -> Result<Completed, Failure>;

    /// Calls one of the functions it describes, which can talk with the
    /// person meanwhile.
    async fn invoke(
        &self,
        name: &str,
        params: Option<Value>,
        caller: &Caller,
    ) -> Result<Value, Failure>;
}

/// What a provider says of itself when it starts.
#[derive(Debug, Clone, Default)]
pub struct Hello {
    pub name: &'static str,
    /// The configuration in force: the one given, with the provider's own
    /// default for every field it was not given.
    pub config: Value,
    pub description: Description,
}

/// Serves a provider to the host that writes `reader` and reads `writer`,
/// until it says to shut down or closes the connection. What is still
/// running then is cancelled. `start` makes the provider from the
/// configuration the host gives for it.
pub async fn serve<P, R, W>(
    start: impl Fn(Option<Value>) -> Result<(P, Hello), Failure>,
    reader: R,
    writer: W,
) -> io::Result<()>
where
    P: Provider,
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let (server, lines) = Server::new(reader);
    let (served, ()) = tokio::join!(answer(start, server), write(writer, lines));

    served
}

async fn answer<P, R>(
    start: impl Fn(Option<Value>) -> Result<(P, Hello), Failure>,
    mut server: Server<R>,
) -> io::Result<()>
where
    P: Provider,
    R: AsyncRead + Unpin,
{
    let mut started: Option<Arc<P>> = None;

    while let Some(request) = server.next().await? {
        let id = request.id;

        if request.method == wire::INITIALIZE {
            let hello = match request.params::<wire::Initialize>() {
                Ok(given) => start(given.config),
                Err(failure) => Err(failure),
            };

            let hello = hello.map(|(provider, hello)| {
                started = Some(Arc::new(provider));

                wire::Initialized::from(hello)
            });

            server.reply(id, hello);

            continue;
        }

        if let Err(failure) = run(&request, started.as_ref(), &mut server) {
            server.reply::<()>(id, Err(failure));
        }
    }

    Ok(())
}

/// Starts to work on a request, or says why it cannot be.
fn run<P, R>(
    request: &Request,
    started: Option<&Arc<P>>,
    server: &mut Server<R>,
) -> Result<(), Failure>
where
    P: Provider,
    R: AsyncRead + Unpin,
{
    let caller = server.caller(request.id);

    let provider = || {
        started
            .cloned()
            .ok_or_else(|| Failure::new(format!("{} came before initialize", request.method)))
    };

    match request.method.as_str() {
        wire::COMPLETE => {
            let params: Complete = request.params()?;
            let provider = provider()?;

            server.start(request.id, async move {
                provider.complete(params, &caller).await
            });
        }

        wire::INVOKE => {
            let wire::Invoke { name, params } = request.params()?;
            let provider = provider()?;

            server.start(request.id, async move {
                provider.invoke(&name, params, &caller).await
            });
        }

        _ => return Err(request.unknown()),
    }

    Ok(())
}
