//! The rumbo harness: the layers put together. It is the host of one front
//! end ([`serve`]): it runs the loop of the core in a session, with a
//! provider, for whoever is at the other end of the connection. Each layer
//! under it knows its own part; this one knows that they are parts of one
//! thing.
//!
//! A harness is one session, as `docs/frontend-protocol.md` says of a
//! host: the one it is told to continue, or a new one, which its first run
//! makes.

mod ambient;
mod compaction;
mod configuration;
mod extensions;
mod followers;
mod functions;
mod harness;
pub mod options;
mod processes;
mod providers;
mod request;
mod setup;
mod skills;
mod source;
mod table;
mod told;

pub use ambient::Places;
pub use configuration::{
    CONFIG_FILE, Change, CompactAt, Configuration, ExtensionChange, ExtensionSet, Limits, Row,
    Section, Set, written,
};
pub use harness::{Error, Settings, serve};
pub use request::{Sent, request};
pub use rumbo_extension::Program;
pub use setup::Setup;
pub use skills::{Skills, find as find_skills};
pub use source::Source;
pub use table::table;
