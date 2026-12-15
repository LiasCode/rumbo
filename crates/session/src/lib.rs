//! How rumbo keeps a conversation. A session is one conversation and the
//! record of the runs that made it: entries that are only ever appended, in
//! files a person can read. This layer keeps them ([`Store`], [`Session`]),
//! says what they mean ([`Entry`], [`Record`]), rebuilds from them the
//! conversation a model is sent ([`build`]), records a run as it happens
//! ([`Recorder`]), and tells what a session holds to whoever shows it
//! ([`history`]), what it cost ([`summarize`]), and where a branch of it can
//! start ([`points`]).

mod clock;
mod entry;
mod history;
mod os;
mod recorder;
mod session;
mod store;
mod summary;
mod transcript;

pub use entry::{
    Assistant, Compaction, Context, Entry, Note, NoteKind, Outcome, Record, Section, System,
};
pub use history::{COMPACTED, Told, history};
pub use recorder::{Recorder, Stamp};
pub use rumbo_core::Said;
pub use session::{Ending, Session};
pub use store::{Info, New, SessionError, Store};
pub use summary::{Point, RunState, Summary, points, summarize};
pub use transcript::{Cache, RESUMED, State, build};
