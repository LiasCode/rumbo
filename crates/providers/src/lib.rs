//! The providers rumbo comes with. Each is a program of its own that the
//! host starts and reaches through the Agent Provider Protocol, as it does
//! any provider somebody writes, and gets no shortcut: this crate knows
//! nothing of the host.

mod anthropic;
mod chatgpt;
mod config;
mod http;
mod openai;
mod server;

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncWrite};

use anthropic::Anthropic;
use chatgpt::ChatGpt;
use openai::OpenAi;
use rumbo_signin::Browser;

pub use chatgpt::Addresses;

/// A provider rumbo comes with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    /// The Claude API.
    Anthropic,
    /// The person's ChatGPT plan.
    ChatGpt,
    /// OpenAI's API, and the many servers that speak it.
    OpenAi,
}

impl Which {
    pub const ALL: [Self; 3] = [Self::Anthropic, Self::ChatGpt, Self::OpenAi];

    pub fn name(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::ChatGpt => "chatgpt",
            Self::OpenAi => "openai",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|each| each.name() == name)
    }
}

/// The value of a variable of the environment, by its name.
pub type Environment = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// What a provider finds where it runs.
#[derive(Clone)]
pub struct Place {
    /// The directory the credentials are kept in.
    pub credentials: PathBuf,
    pub environment: Environment,
    pub browser: Browser,
    pub chatgpt: Addresses,
}

impl Place {
    /// The value of a variable, where an empty one is as if it were not
    /// set.
    fn variable(&self, name: &str) -> Option<String> {
        (self.environment)(name).filter(|value| !value.is_empty())
    }
}

/// Serves a provider to the host that writes `reader` and reads `writer`,
/// until the host is done with it.
pub async fn serve<R, W>(which: Which, place: Place, reader: R, writer: W) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    match which {
        Which::Anthropic => {
            rumbo_serve::serve(|config| Anthropic::start(&place, config), reader, writer).await
        }

        Which::ChatGpt => {
            rumbo_serve::serve(|config| ChatGpt::start(&place, config), reader, writer).await
        }

        Which::OpenAi => {
            rumbo_serve::serve(|config| OpenAi::start(&place, config), reader, writer).await
        }
    }
}
