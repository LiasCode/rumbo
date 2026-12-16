//! The front end's end of the Agent Frontend Protocol
//! (`docs/frontend-protocol.md`), for the front ends rumbo comes with. It
//! opens the connection, reads and writes its messages, and words what
//! they all say the same way. What a front end does with a message, and
//! how it looks, is its own.
//!
//! It knows nothing of the layers a host is made of: a front end anybody
//! writes knows as much.

mod connection;
pub mod wire;
mod words;

pub use connection::{Error, Listener, Speaker, open};
pub use words::{Tally, first_line, subject};
