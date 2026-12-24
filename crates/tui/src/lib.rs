//! The front end rumbo comes with for a person at a terminal: the
//! conversation as it happens, a composer to write in, and the commands the
//! host, the provider, and the extensions offer.
//!
//! It takes the whole terminal while it is there (`screen.rs`), with the
//! composer at the bottom and the conversation over it, which the person
//! goes through (`transcript.rs`).
//!
//! It is a front end like any other: all it knows of rumbo is the Agent
//! Frontend Protocol (`docs/frontend-protocol.md`), which it speaks over
//! the streams it is given (`rumbo-client`), and nothing of the layers a
//! host is made of. It shows one session at a time, and goes to another
//! through what starts it (`sessions.rs`).

mod app;
mod commands;
mod composer;
mod conversation;
mod editor;
mod files;
mod markdown;
mod menu;
mod review;
mod screen;
mod sessions;
mod terminal;
mod text;
mod tool;
mod transcript;

pub use app::{Terminal, run};
pub use crossterm::event;
pub use rumbo_client::Error;
pub use sessions::{Sessions, Stored, To};
pub use terminal::attach;
