//! How rumbo reaches a model. A provider is a program that turns a
//! conversation into the model's next message, and this layer is the host's
//! side of it: what a provider is to the host ([`Provider`]), the provider
//! processes the host starts and speaks the Agent Provider Protocol with
//! ([`Process`], [`Pool`]), and how a provider, with the model chosen for
//! it, becomes what the loop of the core asks ([`ProviderModel`]).
//!
//! The protocol is specified in `docs/protocol.md`.

mod connection;
mod model;
mod pool;
mod process;
mod provider;
mod wire;

pub use model::{Listener, ProviderModel, RETRY_WAITS, Report};
pub use pool::Pool;
pub use process::Process;
pub use provider::{CompleteParams, Completion, Dialog, OnPiece, Piece, Provider, ProviderError};
pub use rumbo_procgroup::Diagnostics;
pub use wire::{Choice, Description, Function, Listing, Usage, VERSION, WireMessage};
