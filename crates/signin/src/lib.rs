//! What signing in to a server with OAuth takes in the person's browser,
//! whoever signs in: values that cannot be guessed, waiting on this machine
//! for the browser to come back, talking with the person meanwhile,
//! asking for tokens, and renewing them one at a time.
//! What is asked of which server, and what is made of its answer, is the
//! caller's.

mod exchange;
mod listener;
mod renewal;
mod visit;

use std::io;
use std::sync::Arc;

pub use exchange::{Denied, exchange};
pub use renewal::{hold, renewal};
pub use visit::{Answer, Visit, random};

/// Opens an address in the person's browser, when there is one to open.
pub type Browser = Arc<dyn Fn(&str) -> io::Result<()> + Send + Sync>;
