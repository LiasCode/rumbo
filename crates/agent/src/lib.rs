//! The rumbo harness: the layers put together. It is the host of one front
//! end ([`serve`]): it runs the loop of the core in a session, with a
//! provider, for whoever is at the other end of the connection. Each layer
//! under it knows its own part; this one knows that they are parts of one
//! thing.
//!
//! A harness is one session, as `docs/frontend-protocol.md` says of a
//! host: the one it is told to continue, or a new one, which its first run
//! makes.

mod followers;
mod functions;
mod harness;
pub mod options;
mod source;
mod told;

pub use harness::{Error, Settings, serve};
pub use source::{Providers, Set, Source};
