//! Starts a program in a group of its own and stops that group, with what
//! each operating system has for it: a process group on Unix, and a console
//! process group on Windows.
//!
//! Every program rumbo starts is started this way, so the terminal's Ctrl-C
//! does not reach it and stopping it stops what it started too. One that is
//! spoken to over its stdin and stdout, as a provider is, is started here
//! whole ([`piped`]).

mod piped;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

pub use piped::{Diagnostics, Piped, piped};
#[cfg(unix)]
pub use unix::{kill, own};
#[cfg(windows)]
pub use windows::{kill, own};
