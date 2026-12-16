//! What signing in to a server with OAuth takes in the person's browser,
//! whoever signs in: values that cannot be guessed, waiting on this machine
//! for the browser to come back, and talking with the person meanwhile.
//! What is asked of which server, and what is made of its answer, is the
//! caller's.

mod listener;
mod visit;

use std::io;
use std::sync::Arc;

pub use visit::{Answer, Visit, random};

/// Opens an address in the person's browser, when there is one to open.
pub type Browser = Arc<dyn Fn(&str) -> io::Result<()> + Send + Sync>;
