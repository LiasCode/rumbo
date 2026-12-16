//! The program's end of the Agent Provider Protocol (`docs/protocol.md`),
//! for the providers rumbo comes with. It reads the host's requests, runs
//! each beside the others so that one can be cancelled, and writes what
//! they answer. What a provider does with a request is its own.
//!
//! It knows nothing of the layers a host is made of: a provider anybody
//! writes knows as much.

mod failure;
mod provider;
mod server;
pub mod wire;

pub use failure::Failure;
pub use provider::{Hello, Provider, serve};
pub use server::Caller;
