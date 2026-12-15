use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use rumbo_core::{Conversation, Said};
use serde_json::Value;

use crate::entry::{Context, Entry, Note, NoteKind, Record, Section, System};
use crate::store::{self, ENTRIES_FILE, Info, SessionError, read_entries};
use crate::transcript::{RESUMED, State, build};
use crate::{clock, os};

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ending {
    /// The model finished the task.
    Done,
    /// The run ended with a problem, which the text explains.
    Failed(String),
    Cancelled,
}

/// A session this process has for itself, which is what lets it append to
/// it. Dropping it gives the session back.
#[derive(Debug)]
pub struct Session {
    info: Mutex<Info>,
    /// The session's directory.
    dir: PathBuf,
    /// The file of the entries.
    path: PathBuf,
    log: Mutex<Log>,
    /// What holds the session, where it is not the entries themselves.
    _held: Option<File>,
}

/// Where the entries are appended, and the last of them.
#[derive(Debug)]
struct Log {
    file: File,
    seq: u64,
}

impl Session {
    pub(crate) fn open(info: Info, dir: PathBuf) -> Result<Self, SessionError> {
        let path = dir.join(ENTRIES_FILE);

        let file = match File::options().read(true).append(true).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(SessionError::NotFound(info.id));
            }
            Err(error) => return Err(error.into()),
        };

        let held = match os::hold(&dir, &file) {
            Ok(held) => held,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                return Err(SessionError::Locked(info.id));
            }
            Err(error) => return Err(error.into()),
        };

        let (entries, whole) = read_entries(&path)?;

        // A line a process died writing is cut off, so the next entry
        // starts a line of its own. Through another open file, since one
        // open for appending cannot cut what it appends to on every system.
        if whole < file.metadata()?.len() {
            File::options().write(true).open(&path)?.set_len(whole)?;
        }

        let log = Log {
            file,
            seq: entries.last().map_or(0, |last| last.seq),
        };

        Ok(Self {
            info: Mutex::new(info),
            dir,
            path,
            log: Mutex::new(log),
            _held: held,
        })
    }

    /// What the session is.
    pub fn info(&self) -> Info {
        self.info
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Gives the session the title a person chose.
    pub fn rename(&self, title: &str) -> Result<(), SessionError> {
        self.change(|info| info.title = title.to_string())
    }

    /// Keeps what the session uses from now on: its provider, the model,
    /// and the values chosen for the provider's options.
    pub fn choose(
        &self,
        provider: &str,
        model: &str,
        options: Option<&Value>,
    ) -> Result<(), SessionError> {
        self.change(|info| {
            info.provider = provider.to_string();
            info.model = model.to_string();
            info.options = options.cloned();
        })
    }

    /// Changes what the session is, on the disk first. What the file holds
    /// is what is changed, since a rumbo that does not hold the session can
    /// have given it another title.
    fn change(&self, apply: impl FnOnce(&mut Info)) -> Result<(), SessionError> {
        let mut info = self.info.lock().unwrap_or_else(PoisonError::into_inner);

        *info = store::change(&self.dir, &info.id, apply)?;

        Ok(())
    }

    /// The entries of the session, oldest first.
    pub fn entries(&self) -> Result<Vec<Entry>, SessionError> {
        Ok(read_entries(&self.path)?.0)
    }

    /// What the entries of the session add up to.
    pub fn state(&self) -> Result<State, SessionError> {
        Ok(build(&self.entries()?))
    }

    /// Appends an entry: one write of one line, which is on the disk before
    /// anything depends on it.
    pub fn append(&self, record: Record) -> Result<Entry, SessionError> {
        let mut log = self.log.lock().unwrap_or_else(PoisonError::into_inner);

        let entry = Entry {
            seq: log.seq + 1,
            time: clock::now(),
            record,
        };

        let mut line = entry.encode()?;

        line.push('\n');

        log.file.write_all(line.as_bytes())?;
        log.file.sync_all()?;

        // This is when the session was last used, which listing reads back.
        log.file.set_modified(entry.time)?;
        log.seq = entry.seq;

        Ok(entry)
    }

    /// Starts a run on what a person asked, and the files they gave with
    /// it, and returns the conversation the model is to answer. `system` is
    /// what the model is sent with it, which is recorded when it changed,
    /// and `changed` the ambient context the model is told of before.
    pub fn begin(
        &self,
        system: &System,
        changed: Vec<Section>,
        text: &str,
        files: &[String],
    ) -> Result<Conversation, SessionError> {
        self.prepare(system, changed)?;

        self.append(Record::User(Said {
            text: text.to_string(),
            files: files.to_vec(),
            ..Said::default()
        }))?;

        Ok(self.state()?.conversation)
    }

    /// Continues the session's last run, which ended by failure, by cancel,
    /// or with its process, and returns the conversation the model is to
    /// answer. A session whose last run finished has nothing to continue.
    pub fn resume(
        &self,
        system: &System,
        changed: Vec<Section>,
    ) -> Result<Conversation, SessionError> {
        if !self.state()?.unfinished {
            return Err(SessionError::NothingToResume);
        }

        self.prepare(system, changed)?;

        self.append(Record::Harness(RESUMED.into()))?;

        Ok(self.state()?.conversation)
    }

    /// Records how a run ended, so the session shows it, and so a later
    /// resume knows whether there is something to continue.
    pub fn finish(&self, ending: &Ending) -> Result<(), SessionError> {
        let (kind, text) = match ending {
            Ending::Done => (NoteKind::Done, ""),
            Ending::Failed(why) => (NoteKind::Failed, why.as_str()),
            Ending::Cancelled => (NoteKind::Cancelled, ""),
        };

        self.note(kind, text)
    }

    pub(crate) fn note(&self, kind: NoteKind, text: &str) -> Result<(), SessionError> {
        self.append(Record::Note(Note {
            kind,
            text: text.to_string(),
        }))?;

        Ok(())
    }

    /// Records the system prompt and the tools when they are not the ones
    /// the session has, and the ambient context that changed.
    fn prepare(&self, system: &System, changed: Vec<Section>) -> Result<(), SessionError> {
        if self.state()?.system != *system {
            self.append(Record::System(system.clone()))?;
        }

        if !changed.is_empty() {
            self.append(Record::Context(Context { sections: changed }))?;
        }

        Ok(())
    }
}
