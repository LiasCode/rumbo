//! The front end rumbo comes with for a person at a terminal: the
//! conversation as it happens, a composer to write in, and the commands the
//! host, the provider, and the extensions offer.
//!
//! It draws over the bottom of the terminal alone (`screen.rs`). What is
//! finished goes above and stays there, as what any program writes does.
//!
//! It is a front end like any other: all it knows of rumbo is the Agent
//! Frontend Protocol (`docs/frontend-protocol.md`), which it speaks over
//! the streams it is given (`rumbo-client`), and nothing of the layers a
//! host is made of.

mod app;
mod commands;
mod composer;
mod conversation;
mod markdown;
mod menu;
mod screen;
mod terminal;
mod text;

pub use app::{Terminal, run};
pub use crossterm::event;
pub use rumbo_client::Error;
pub use terminal::attach;
