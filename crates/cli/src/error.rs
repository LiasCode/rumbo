use std::io;

use rumbo_session::SessionError;

/// Why rumbo did not do what it was asked, in words for the person who
/// started it.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Said(String),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Harness(#[from] rumbo_agent::Error),
}

impl Error {
    pub fn said(why: impl Into<String>) -> Self {
        Self::Said(why.into())
    }
}
