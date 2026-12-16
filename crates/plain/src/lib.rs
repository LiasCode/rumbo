//! The front end rumbo comes with, for pipes and scripts: the model's text
//! goes to stdout and what happens meanwhile to stderr, with no control of
//! the terminal.
//!
//! It is a front end like any other: all it knows of rumbo is the Agent
//! Frontend Protocol (`docs/frontend-protocol.md`), which it speaks over
//! the streams it is given (`rumbo-client`), and nothing of the layers a
//! host is made of.

mod connection;
mod plain;

pub use plain::{Terminal, run};
pub use rumbo_client::Error;
