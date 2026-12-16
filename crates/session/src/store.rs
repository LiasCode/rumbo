use std::collections::HashMap;
use std::fs::{self, File};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clock;
use crate::entry::{Entry, Record};
use crate::os::{self, Held};
use crate::session::Session;
use crate::summary::Summary;

pub(crate) const SESSION_FILE: &str = "session.json";
pub(crate) const ENTRIES_FILE: &str = "entries.jsonl";

/// What the title of a branch starts with, before the title of the session
/// it came from.
const BRANCH: &str = "Branch ";

/// Why something could not be done with a session.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("session {0} not found")]
    NotFound(String),
    #[error("session {0} is in use by another rumbo process")]
    Locked(String),
    #[error("a title needs some text")]
    NoTitle,
    #[error("nothing to resume: the last run of this session finished")]
    NothingToResume,
    /// A file of a session does not hold what it should.
    #[error("{}: {why}", path.display())]
    Unreadable { path: PathBuf, why: String },
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

/// What a session is. `dir` is the directory it was started in and works
/// in, which is what sessions are listed and continued by.
#[derive(Debug, Clone, PartialEq)]
pub struct Info {
    pub id: String,
    pub dir: String,
    pub title: String,
    /// The provider and the model the session uses.
    pub provider: String,
    pub model: String,
    /// The values of the provider's options chosen in the session.
    pub options: Option<Value>,
    /// The session a branch started from, and the last of its entries the
    /// branch took.
    pub parent: Option<String>,
    pub parent_seq: Option<u64>,
    pub created: SystemTime,
    /// When the session was last used.
    pub used: SystemTime,
}

/// What a new session starts as.
#[derive(Debug, Clone, Default)]
pub struct New {
    pub dir: String,
    pub title: String,
    pub provider: String,
    pub model: String,
    pub options: Option<Value>,
}

/// The sessions, in files a person can read. Each is a directory of its
/// own under `sessions`, named by the session's id:
///
/// ```text
/// sessions/<id>/session.json    what the session is, and what it chose
/// sessions/<id>/entries.jsonl   its entries, one to a line, only appended
/// ```
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

/// `session.json`. The session's id is its directory's name.
#[derive(Serialize, Deserialize)]
struct Described {
    dir: String,
    #[serde(default)]
    title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    provider: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    options: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_seq: Option<u64>,
    created_at: String,
}

impl Store {
    /// The store whose sessions are under the directory `data`, which does
    /// not have to exist: it is made when the first session is.
    pub fn new(data: impl Into<PathBuf>) -> Self {
        Self {
            root: data.into().join("sessions"),
        }
    }

    /// Makes a session, and opens it for this process alone.
    pub fn create(&self, new: New) -> Result<Session, SessionError> {
        let created = clock::now();

        let described = Described {
            dir: new.dir,
            title: new.title,
            provider: new.provider,
            model: new.model,
            options: new.options,
            parent: None,
            parent_seq: None,
            created_at: clock::write(created),
        };

        let id = self.make(&described, created, "")?;

        self.open(&id)
    }

    /// Makes a branch of the session `from`: a new session with a copy of
    /// its entries up to the one numbered `up_to`. The entries keep their
    /// numbers and times, so the history of the branch reads as the other's
    /// did. No process holds the branch when it is made, and the session it
    /// came from is left as it is.
    pub fn branch(&self, from: &str, up_to: u64) -> Result<Info, SessionError> {
        let dir = self.dir(from)?;
        let source = self.session(from)?;
        let path = dir.join(ENTRIES_FILE);
        // Keep the original lines, including fields this version does not know.
        let mut copied = String::new();
        scan_entries(&path, |entry, line| {
            if entry.seq <= up_to {
                copied.push_str(line);
            }
        })?;

        let created = clock::now();

        // A list of sessions tells the branch from where it came from by
        // its title.
        let title = match source.title.as_str() {
            "" => String::new(),
            title if title.starts_with(BRANCH) => title.to_string(),
            title => format!("{BRANCH}{title}"),
        };

        let described = Described {
            title,
            parent: Some(source.id.clone()),
            parent_seq: Some(up_to),
            created_at: clock::write(created),
            ..Described::from(&source)
        };

        let id = self.make(&described, created, &copied)?;

        self.session(&id)
    }

    /// Makes the directory of a new session that holds `entries`, and
    /// returns its id.
    fn make(
        &self,
        described: &Described,
        created: SystemTime,
        entries: &str,
    ) -> Result<String, SessionError> {
        rumbo_files::private_dir(&self.root)?;

        // It is made under another name and then renamed, so it is only
        // ever seen whole.
        let staging = tempfile::Builder::new()
            .prefix(".new-")
            .tempdir_in(&self.root)?;

        let mut entries_file = File::create(staging.path().join(ENTRIES_FILE))?;

        entries_file.write_all(entries.as_bytes())?;
        entries_file.sync_all()?;
        entries_file.set_modified(created)?;
        drop(entries_file);

        write(staging.path(), described)?;

        // An id another session has is tried again, since a directory does
        // not take the place of one that holds something.
        loop {
            let id = new_id();

            match fs::rename(staging.path(), self.root.join(&id)) {
                Ok(()) => {
                    // The directory is the session's now, not one to clean.
                    let _ = staging.keep();

                    return Ok(id);
                }
                Err(_) if self.root.join(&id).exists() => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Opens a session for this process alone, until what it returns is
    /// dropped or the process ends: two processes that append to one
    /// session would interleave their entries into a history neither sent.
    pub fn open(&self, id: &str) -> Result<Session, SessionError> {
        let info = self.session(id)?;

        Session::open(info, self.dir(id)?)
    }

    /// What the session `id` is.
    pub fn session(&self, id: &str) -> Result<Info, SessionError> {
        read(&self.dir(id)?, id)
    }

    /// The sessions of the directory `dir`, or of every directory, most
    /// recently used first.
    pub fn sessions(&self, dir: Option<&str>) -> Result<Vec<Info>, SessionError> {
        let listed = match fs::read_dir(&self.root) {
            Ok(listed) => listed,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };

        let mut sessions = Vec::new();

        for each in listed {
            let each = each?;
            let name = each.file_name();

            // What starts with a dot is a session being made or deleted.
            let Some(id) = name.to_str().filter(|id| !id.starts_with('.')) else {
                continue;
            };

            if !each.file_type()?.is_dir() {
                continue;
            }

            match self.session(id) {
                Ok(session) if dir.is_none_or(|dir| session.dir == dir) => sessions.push(session),
                Ok(_) => {}
                // One another process deleted since the directory was read.
                Err(SessionError::NotFound(_)) => {}
                Err(error) => return Err(error),
            }
        }

        sessions.sort_by(|a, b| (b.used, b.created, &b.id).cmp(&(a.used, a.created, &a.id)));

        Ok(sessions)
    }

    /// The entries of a session, oldest first. A session that is not there
    /// has none.
    pub fn entries(&self, id: &str) -> Result<Vec<Entry>, SessionError> {
        let Ok(dir) = self.dir(id) else {
            return Ok(Vec::new());
        };

        Ok(read_entries(&dir.join(ENTRIES_FILE))?.0)
    }

    /// The entries of a session as its file has them, one to a line, oldest
    /// first.
    pub fn log(&self, id: &str) -> Result<String, SessionError> {
        let mut log = String::new();
        scan_lines(&self.dir(id)?.join(ENTRIES_FILE), |_, line| {
            log.push_str(line);
            Ok(())
        })?;

        Ok(log)
    }

    /// Writes complete log lines as they are read, returning the number of bytes written.
    pub fn write_log(&self, id: &str, mut output: impl Write) -> Result<u64, SessionError> {
        scan_lines(&self.dir(id)?.join(ENTRIES_FILE), |_, line| {
            output.write_all(line.as_bytes())?;
            Ok(())
        })
    }

    /// Adds up a session without keeping its history in memory.
    pub fn summary(&self, id: &str) -> Result<Summary, SessionError> {
        let mut summary = Summary::default();
        scan_entries(&self.dir(id)?.join(ENTRIES_FILE), |entry, _| {
            summary.add(&entry);
        })?;

        Ok(summary)
    }

    /// Whether a process holds the session, this one included.
    pub fn in_use(&self, id: &str) -> Result<bool, SessionError> {
        let held = self.dir(id).and_then(|dir| hold(&dir, id));

        match held {
            Ok(_) => Ok(false),
            Err(SessionError::Locked(_)) => Ok(true),
            // A session that is not there is held by nobody.
            Err(SessionError::NotFound(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Gives a session the title a person chose, also one a process holds.
    pub fn rename(&self, id: &str, title: &str) -> Result<Info, SessionError> {
        rename(&self.dir(id)?, id, title)
    }

    /// Deletes a session and its entries, unless a process holds it.
    pub fn delete(&self, id: &str) -> Result<(), SessionError> {
        let dir = self.dir(id)?;
        let held = hold(&dir, id)?;

        // It is renamed first, so it is never seen half deleted.
        let doomed = self.root.join(format!(".deleted-{id}-{}", new_id()));

        os::take_away(held, &dir, &doomed).map_err(|error| refused(error, id))?;
        fs::remove_dir_all(doomed)?;

        Ok(())
    }

    /// What a person asked in the sessions of the directory `dir`: the
    /// objectives, and what was said to runs while they worked, most recent
    /// first and each once, up to `limit`.
    pub fn recall(&self, dir: &str, limit: usize) -> Result<Vec<String>, SessionError> {
        // Each text is kept once, at the last time it was said.
        let mut latest: HashMap<String, SystemTime> = HashMap::new();

        for session in self.sessions(Some(dir))? {
            for entry in self.entries(&session.id)? {
                let (Record::User(said) | Record::Steer(said)) = entry.record else {
                    continue;
                };

                if said.text.is_empty() {
                    continue;
                }

                let time = latest.entry(said.text).or_insert(entry.time);

                *time = entry.time.max(*time);
            }
        }

        let mut asked: Vec<_> = latest.into_iter().collect();

        asked.sort_by(|a, b| (b.1, &a.0).cmp(&(a.1, &b.0)));
        asked.truncate(limit);

        Ok(asked.into_iter().map(|(text, _)| text).collect())
    }

    /// The directory of a session. A name that could be anything but a
    /// directory of sessions is no session's.
    fn dir(&self, id: &str) -> Result<PathBuf, SessionError> {
        if id.is_empty() || id.starts_with('.') || id.contains(['/', '\\']) {
            return Err(SessionError::NotFound(id.to_string()));
        }

        Ok(self.root.join(id))
    }
}

impl From<&Info> for Described {
    fn from(info: &Info) -> Self {
        Self {
            dir: info.dir.clone(),
            title: info.title.clone(),
            provider: info.provider.clone(),
            model: info.model.clone(),
            options: info.options.clone(),
            parent: info.parent.clone(),
            parent_seq: info.parent_seq,
            created_at: clock::write(info.created),
        }
    }
}

/// What the session `id`, whose directory is `dir`, is.
fn read(dir: &Path, id: &str) -> Result<Info, SessionError> {
    let path = dir.join(SESSION_FILE);

    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(SessionError::NotFound(id.to_string()));
        }
        Err(error) => return Err(error.into()),
    };

    let unreadable = |why: String| SessionError::Unreadable {
        path: path.clone(),
        why,
    };

    let described: Described =
        serde_json::from_str(&raw).map_err(|error| unreadable(error.to_string()))?;

    let created = clock::read(&described.created_at)
        .ok_or_else(|| unreadable(format!("created_at: {:?}", described.created_at)))?;

    // A session was last used when its entries last changed: each append
    // sets that time itself.
    let used = fs::metadata(dir.join(ENTRIES_FILE))
        .and_then(|entries| entries.modified())
        .map_or(created, |changed| changed.max(created));

    Ok(Info {
        id: id.to_string(),
        dir: described.dir,
        title: described.title,
        provider: described.provider,
        model: described.model,
        options: described.options,
        parent: described.parent,
        parent_seq: described.parent_seq,
        created,
        used,
    })
}

/// Writes `session.json` in `dir`, for a person to read. It takes the place
/// of the one there in one step, so it is never read half written.
fn write(dir: &Path, described: &Described) -> Result<(), SessionError> {
    let mut written = serde_json::to_vec_pretty(described)?;

    written.push(b'\n');

    rumbo_files::replace(&dir.join(SESSION_FILE), &written)?;

    Ok(())
}

/// Takes the session `id`, whose directory is `dir`, for this process alone,
/// until what it returns is dropped or the process ends.
pub(crate) fn hold(dir: &Path, id: &str) -> Result<Held, SessionError> {
    let entries = File::options()
        .read(true)
        .append(true)
        .open(dir.join(ENTRIES_FILE))
        .map_err(|error| refused(error, id))?;

    os::hold(dir, entries).map_err(|error| refused(error, id))
}

/// What a failure of the system on the files of the session `id` says of it.
fn refused(error: io::Error, id: &str) -> SessionError {
    match error.kind() {
        io::ErrorKind::NotFound => SessionError::NotFound(id.to_string()),
        io::ErrorKind::WouldBlock => SessionError::Locked(id.to_string()),
        _ => error.into(),
    }
}

/// Gives the session `id`, whose directory is `dir`, a title, on one line.
pub(crate) fn rename(dir: &Path, id: &str, title: &str) -> Result<Info, SessionError> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");

    if title.is_empty() {
        return Err(SessionError::NoTitle);
    }

    change(dir, id, |info| info.title = title)
}

/// Changes what the session `id`, whose directory is `dir`, is, and returns
/// what it is then. The directory is held meanwhile, so two processes that
/// read the file to write it back do not lose each other's change.
pub(crate) fn change(
    dir: &Path,
    id: &str,
    apply: impl FnOnce(&mut Info),
) -> Result<Info, SessionError> {
    let _held = match rumbo_files::hold(dir) {
        Ok(held) => held,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(SessionError::NotFound(id.to_string()));
        }
        Err(error) => return Err(error.into()),
    };

    let mut info = read(dir, id)?;

    apply(&mut info);
    write(dir, &Described::from(&info))?;

    Ok(info)
}

/// The id of a new session: eight hexadecimal digits that nothing chose.
fn new_id() -> String {
    // The state of a hasher is the randomness the standard library has.
    let random = RandomState::new().build_hasher().finish();

    format!("{:08x}", random as u32)
}

/// Reads the entries in the file at `path`, and says how many of its bytes
/// they take. A last line without its end is one a process died writing:
/// it is no entry, and is left out of both.
pub(crate) fn read_entries(path: &Path) -> Result<(Vec<Entry>, u64), SessionError> {
    let mut entries = Vec::new();
    let whole = scan_entries(path, |entry, _| entries.push(entry))?;

    Ok((entries, whole))
}

fn scan_entries(path: &Path, mut visit: impl FnMut(Entry, &str)) -> Result<u64, SessionError> {
    scan_lines(path, |number, line| {
        let entry = Entry::decode(line).map_err(|why| SessionError::Unreadable {
            path: path.to_path_buf(),
            why: format!("line {number}: {why}"),
        })?;

        visit(entry, line);
        Ok(())
    })
}

/// Visits complete lines, including their newline. Limit the read to the
/// initial length so it never chases a run that is still appending entries.
fn scan_lines(
    path: &Path,
    mut visit: impl FnMut(usize, &str) -> Result<(), SessionError>,
) -> Result<u64, SessionError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.into()),
    };

    let length = file.metadata()?.len();
    let mut reader = BufReader::new(file.take(length));
    let mut bytes = Vec::new();
    let mut whole = 0;
    let mut number = 0;

    loop {
        bytes.clear();
        reader.read_until(b'\n', &mut bytes)?;

        // A partial write can end inside a UTF-8 character.
        if !bytes.ends_with(b"\n") {
            break;
        }

        number += 1;
        let line = std::str::from_utf8(&bytes).map_err(|error| SessionError::Unreadable {
            path: path.to_path_buf(),
            why: format!("line {number}: {error}"),
        })?;

        visit(number, line)?;
        whole += bytes.len() as u64;
    }

    Ok(whole)
}
