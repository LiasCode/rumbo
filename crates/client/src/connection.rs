use std::io;

use rumbo_jsonrpc::{self as jsonrpc, Incoming};
use serde::Serialize;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines};

use crate::wire::{self, Attached};

/// Why a front end could not do its work.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the host closed the connection")]
    Closed,
    #[error(
        "{name} speaks version {ours} of the protocol, and the host speaks version {host}",
        ours = wire::VERSION
    )]
    Version { name: &'static str, host: u32 },
    /// What was chosen for it that it cannot start with.
    #[error("{0}")]
    Config(String),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Opens the connection of the front end called `name`: hears what the host
/// says it is attached to, and says hello back, or why it cannot be this
/// host's front end.
pub async fn open<R, W>(
    reader: R,
    writer: W,
    name: &'static str,
) -> Result<(Listener<R>, Speaker<W>, Attached), Error>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut listener = Listener {
        lines: BufReader::new(reader).lines(),
    };

    let mut speaker = Speaker { writer, last: 0 };

    // The host speaks first.
    let (id, attached) = loop {
        let message = listener.next().await?;

        if message.method.as_deref() == Some(wire::INITIALIZE)
            && let Some(id) = message.id
        {
            break (id, message.params::<Attached>().unwrap_or_default());
        }
    };

    let refused = if attached.protocol != wire::VERSION {
        Some(Error::Version {
            name,
            host: attached.protocol,
        })
    } else {
        unknown(name, attached.config.as_ref()).map(Error::Config)
    };

    if let Some(refused) = refused {
        speaker
            .refuse(id, jsonrpc::INVALID_PARAMS, &refused.to_string())
            .await?;

        return Err(refused);
    }

    let hello = wire::Hello {
        protocol: wire::VERSION,
        name,
    };

    speaker.answer(id, &hello).await?;

    Ok((listener, speaker, attached))
}

/// What reads the host's messages.
pub struct Listener<R> {
    lines: Lines<BufReader<R>>,
}

impl<R: AsyncRead + Unpin> Listener<R> {
    /// The next message of the host. A line that is not one is skipped. One
    /// that is given up while it waits loses nothing.
    pub async fn next(&mut self) -> Result<Incoming, Error> {
        loop {
            let line = self.lines.next_line().await?.ok_or(Error::Closed)?;

            if let Some(message) = Incoming::parse(&line) {
                return Ok(message);
            }
        }
    }
}

/// What writes to the host.
pub struct Speaker<W> {
    writer: W,
    /// The id of the last request sent.
    last: i64,
}

impl<W: AsyncWrite + Unpin> Speaker<W> {
    /// Sends a request, and returns the id its answer carries.
    pub async fn request<P: Serialize>(&mut self, method: &str, params: &P) -> Result<i64, Error> {
        self.last += 1;

        self.line(jsonrpc::request(self.last, method, params))
            .await?;

        Ok(self.last)
    }

    /// Sends what is not answered.
    pub async fn notify<P: Serialize>(&mut self, method: &str, params: &P) -> Result<(), Error> {
        self.line(jsonrpc::notification(method, params)).await
    }

    /// Answers the host's request `id`.
    pub async fn answer<T: Serialize>(&mut self, id: i64, result: &T) -> Result<(), Error> {
        self.line(jsonrpc::result(id, result)).await
    }

    /// Answers the host's request `id` with why it has no result.
    pub async fn refuse(&mut self, id: i64, code: i64, why: &str) -> Result<(), Error> {
        self.line(jsonrpc::failure(id, code, why)).await
    }

    async fn line(&mut self, line: serde_json::Result<String>) -> Result<(), Error> {
        let mut line = line.map_err(io::Error::other)?;

        line.push('\n');

        self.writer.write_all(line.as_bytes()).await?;
        self.writer.flush().await?;

        Ok(())
    }
}

/// Says why a front end cannot start with what was chosen for it: the ones
/// rumbo comes with have no configuration, so any field is one they do not
/// have. The host keeps what it is given unchecked, since a front end
/// checks it when it starts.
fn unknown(name: &str, given: Option<&Value>) -> Option<String> {
    let fields = match given? {
        Value::Object(fields) if fields.is_empty() => return None,
        Value::Object(fields) => fields,
        Value::Null => return None,
        _ => return Some(format!("the configuration of {name} is not an object")),
    };

    let mut names: Vec<&str> = fields.keys().map(String::as_str).collect();

    names.sort_unstable();

    Some(format!(
        "{name} has no configuration, and was given {}; take it out of frontends.{name}.config",
        names.join(", ")
    ))
}
