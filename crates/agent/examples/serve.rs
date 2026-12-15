//! The harness as a program a front end starts:
//!
//!     cargo run -p rumbo-agent --example serve -- <data> <session|new> <model> <provider command...>
//!
//! It speaks the Agent Frontend Protocol (docs/frontend-protocol.md) on its
//! stdin and stdout, as `rumbo serve` will. The sessions are kept under
//! the directory `data`: `new` leaves the first run to make one, in the
//! current directory, and an id continues that session where it was left.
//! The provider is any program that speaks the Agent Provider Protocol
//! (docs/protocol.md).

use std::sync::Arc;

use rumbo_agent::{Change, Configuration, Set, Settings, Source, serve};
use rumbo_core::CancellationToken;
use rumbo_provider::{Diagnostics, Pool};

/// What the user chose, which here is one provider: a process of its own that
/// starts when it is first needed. What it writes to its stderr goes where
/// the harness says, which is to the front end.
struct Only {
    command: Vec<String>,
}

const NAME: &str = "example";

impl Configuration for Only {
    fn providers(&self) -> Result<Vec<(String, String)>, String> {
        Ok(vec![(NAME.to_string(), self.command.join(" "))])
    }

    fn provider(&self, name: &str) -> Result<Set, String> {
        match name {
            NAME => Ok(Set::default()),
            _ => Err(format!("there is no provider {name}")),
        }
    }

    fn connect(
        &self,
        name: &str,
        _change: Option<&Change>,
        diagnostics: Diagnostics,
    ) -> Result<Arc<dyn Source>, String> {
        self.provider(name)?;

        Ok(Arc::new(Pool::new(self.command.clone(), None, diagnostics)))
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    let [data, session, model, command @ ..] = args.as_slice() else {
        return Err("usage: serve <data> <session|new> <model> <provider command...>".into());
    };

    let settings = Settings {
        data: data.into(),
        dir: std::env::current_dir()?,
        session: Some(session.clone()).filter(|session| session != "new"),
        provider: NAME.to_string(),
        model: model.clone(),
        ..Settings::default()
    };

    let chosen = Only {
        command: command.to_vec(),
    };

    // Nothing ends this harness but its front end.
    let stop = CancellationToken::new();

    serve(
        tokio::io::stdin(),
        tokio::io::stdout(),
        settings,
        stop,
        Arc::new(chosen),
    )
    .await?;

    Ok(())
}
