//! How rumbo is given more tools than its own. An extension is a program
//! that gives the model tools, tells it things without being asked, offers
//! the person functions, and is told what the runs do. This layer is the
//! host's side of it: the extensions there are, a process each, spoken to
//! with the Agent Extension Protocol ([`Extensions`]), and what they give a
//! run ([`Offers`]).
//!
//! The protocol is specified in `docs/extension-protocol.md`.

mod connection;
mod extensions;
mod host;
mod offers;
mod picture;
mod process;
mod tool;
mod wire;

pub use connection::ExtensionError;
pub use extensions::{Extensions, Named, Program};
pub use offers::{Offers, Own, Told};
pub use wire::VERSION;
