//! What differs between operating systems for a front end the host
//! starts, kept here so the rest is the same on all of them: how the
//! program is given its ends of the protocol, besides the terminal.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub(crate) use unix::start;
#[cfg(windows)]
pub(crate) use windows::start;
