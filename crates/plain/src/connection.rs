use std::io;

use rumbo_jsonrpc::{self as jsonrpc, Incoming};
use serde::Serialize;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::sync::mpsc;

use crate::wire::{self, Attached, Event, RunParams, RunResult};

/// What this front end is called.
const NAME: &str = "plain";

/// Why the front end could not do its work.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the host closed the connection")]
    Closed,
    #[error(
        "plain speaks version {ours} of the protocol, and the host speaks version {host}",
        ours = wire::VERSION
    )]
    Version { host: u32 },
    /// What was chosen for it that it cannot start with.
    #[error("{0}")]
    Config(String),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// What a run does next.
pub(crate) enum Step {
    /// Something happened in it.
    Event(Event),
    /// It is over.
    Ended(RunResult),
    /// The host did not take it, and says why.
    Refused(String),
}

/// The front end's end of the protocol with its host.
pub(crate) struct Host<R, W> {
    lines: Lines<BufReader<R>>,
    writer: W,
    /// The id of the last request sent.
    last: i64,
}

impl<R, W> Host<R, W>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    /// Opens the connection: hears what the host says it is attached to,
    /// and says hello back, or why it cannot be this host's front end.
    pub async fn open(reader: R, writer: W) -> Result<(Self, Attached), Error> {
        let mut host = Self {
            lines: BufReader::new(reader).lines(),
            writer,
            last: 0,
        };

        // The host speaks first.
        let (id, attached) = loop {
            let message = host.next().await?;

            if message.method.as_deref() == Some(wire::INITIALIZE)
                && let Some(id) = message.id
            {
                break (id, message.params::<Attached>().unwrap_or_default());
            }
        };

        let refused = if attached.protocol != wire::VERSION {
            Some(Error::Version {
                host: attached.protocol,
            })
        } else {
            unknown(attached.config.as_ref()).map(Error::Config)
        };

        if let Some(refused) = refused {
            host.line(jsonrpc::failure(
                id,
                jsonrpc::INVALID_PARAMS,
                &refused.to_string(),
            ))
            .await?;

            return Err(refused);
        }

        let hello = wire::Hello {
            protocol: wire::VERSION,
            name: NAME,
        };

        host.line(jsonrpc::result(id, &hello)).await?;

        Ok((host, attached))
    }

    /// Asks for a run, and returns the id that names it.
    pub async fn start(&mut self, params: &RunParams<'_>) -> Result<i64, Error> {
        self.request(wire::RUN, params).await
    }

    /// Waits for the next thing the run `id` does: something that happens
    /// in it, or its end. Each of `interrupts` asks the host to stop the
    /// run, which still ends by its answer.
    pub async fn step(
        &mut self,
        id: i64,
        interrupts: &mut mpsc::Receiver<()>,
    ) -> Result<Step, Error> {
        let mut listening = true;

        loop {
            let message = tokio::select! {
                message = self.next() => message?,

                interrupt = interrupts.recv(), if listening => {
                    match interrupt {
                        Some(()) => {
                            let cancel = wire::Cancel { run: id };

                            self.line(jsonrpc::notification(wire::CANCEL, &cancel)).await?;
                        }

                        None => listening = false,
                    }

                    continue;
                }
            };

            match (message.id, message.method.as_deref()) {
                (None, Some(wire::EVENT)) => {
                    if let Some(event) = message.params::<Event>() {
                        return Ok(Step::Event(event));
                    }
                }

                (Some(answered), None) if answered == id => {
                    if let Some(refused) = message.error {
                        return Ok(Step::Refused(refused.message));
                    }

                    let result = message
                        .result
                        .and_then(|result| serde_json::from_str(result.get()).ok());

                    return Ok(Step::Ended(result.unwrap_or_default()));
                }

                // This front end answers nothing the host could ask of it.
                (Some(asked), Some(method)) => {
                    let why = format!("plain does not answer {method}");

                    self.line(jsonrpc::failure(asked, jsonrpc::METHOD_NOT_FOUND, &why))
                        .await?;
                }

                _ => {}
            }
        }
    }

    async fn request<P: Serialize>(&mut self, method: &str, params: &P) -> Result<i64, Error> {
        self.last += 1;

        self.line(jsonrpc::request(self.last, method, params))
            .await?;

        Ok(self.last)
    }

    async fn line(&mut self, line: serde_json::Result<String>) -> Result<(), Error> {
        let mut line = line.map_err(io::Error::other)?;

        line.push('\n');

        self.writer.write_all(line.as_bytes()).await?;
        self.writer.flush().await?;

        Ok(())
    }

    /// The next message of the host. A line that is not one is skipped.
    async fn next(&mut self) -> Result<Incoming, Error> {
        loop {
            let line = self.lines.next_line().await?.ok_or(Error::Closed)?;

            if let Some(message) = Incoming::parse(&line) {
                return Ok(message);
            }
        }
    }
}

/// Says why plain cannot start with what was chosen for it: it has no
/// configuration, so any field is one it does not have. The host keeps
/// what it is given unchecked, since a front end checks it when it starts.
fn unknown(given: Option<&Value>) -> Option<String> {
    let fields = match given? {
        Value::Object(fields) if fields.is_empty() => return None,
        Value::Object(fields) => fields,
        Value::Null => return None,
        _ => return Some("the configuration of plain is not an object".to_string()),
    };

    let mut names: Vec<&str> = fields.keys().map(String::as_str).collect();

    names.sort_unstable();

    Some(format!(
        "plain has no configuration, and was given {}; take it out of frontends.plain.config",
        names.join(", ")
    ))
}
