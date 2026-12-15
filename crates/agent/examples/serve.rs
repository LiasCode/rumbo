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

use rumbo_agent::{Settings, serve};
use rumbo_core::CancellationToken;
use rumbo_provider::Pool;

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
        provider: "example".to_string(),
        model: model.clone(),
        ..Settings::default()
    };

    // The provider is a process of its own, started when it is first
    // needed. What it writes to its stderr goes where the harness says,
    // which is to the front end.
    let command = command.to_vec();

    // Nothing ends this harness but its front end.
    let stop = CancellationToken::new();

    serve(
        tokio::io::stdin(),
        tokio::io::stdout(),
        settings,
        stop,
        |diagnostics| Arc::new(Pool::new(command, None, diagnostics)),
    )
    .await?;

    Ok(())
}
