//! Starts a program in a group of its own and stops that group, with what
//! each operating system has for it: a process group on Unix, and a console
//! process group on Windows.
//!
//! Every program rumbo starts is started this way, so the terminal's Ctrl-C
//! does not reach it and stopping it stops what it started too.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::{kill, own};
#[cfg(windows)]
pub use windows::{kill, own};
