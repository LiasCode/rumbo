//! The other sessions. The host of a session knows nothing of them, so
//! whoever starts this front end gives it the way to find them and to go to
//! one, and this is where the person looks for it.

use std::path::Path;
use std::time::SystemTime;

use rumbo_client::first_line;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::composer::Composer;
use crate::menu::CHOSEN;
use crate::text::{Line, Style, clean, width};

/// The most columns the name of a directory takes, so the title is seen.
const DIR_COLUMNS: usize = 20;

/// The way to the sessions besides the one shown.
pub trait Sessions {
    type Reader: AsyncRead + Unpin;
    type Writer: AsyncWrite + Unpin;

    /// The stored sessions of the directory `dir`, or of every one, most
    /// recently used first, or why they cannot be listed.
    fn list(&self, dir: Option<&str>) -> Result<Vec<Stored>, String>;

    /// Starts a host for a session, and returns what it writes and what it
    /// reads, or why it did not start. The host of before goes on until its
    /// connection is closed, so one that does not start leaves the person
    /// where they were.
    fn open(
        &mut self,
        to: &To,
    ) -> impl Future<Output = Result<(Self::Reader, Self::Writer), String>>;
}

/// A session that can be gone to.
#[derive(Debug, Clone, PartialEq)]
pub struct Stored {
    pub id: String,
    pub title: String,
    /// The directory it works in.
    pub dir: String,
    pub used: SystemTime,
    /// Whether a rumbo process has it open, this one included.
    pub in_use: bool,
}

/// Where a person goes from the session shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum To {
    /// A new session, in a directory.
    New { dir: String },
    /// A stored one, by its id.
    Stored(String),
}

/// Looks for a session among the stored ones, as the person writes what
/// they remember of it.
pub(crate) struct Finder {
    pub query: Composer,
    pub selected: usize,
    /// Whether it looks in every directory, and not only in the one of the
    /// session shown.
    pub everywhere: bool,
    listed: Vec<Stored>,
}

impl Finder {
    pub fn new(listed: Vec<Stored>) -> Self {
        Self {
            query: Composer::default(),
            selected: 0,
            everywhere: false,
            listed,
        }
    }

    /// Looks among `listed` from now on, for what is written already.
    pub fn look(&mut self, everywhere: bool, listed: Vec<Stored>) {
        self.everywhere = everywhere;
        self.listed = listed;
        self.selected = 0;
    }

    /// The sessions that have each word written, in the title, the
    /// directory, or the id.
    fn matches(&self) -> impl Iterator<Item = &Stored> {
        let query = self.query.text().to_lowercase();

        self.listed.iter().filter(move |stored| {
            let sought = format!("{} {} {}", stored.title, stored.dir, stored.id).to_lowercase();

            query.split_whitespace().all(|word| sought.contains(word))
        })
    }

    pub fn chosen(&self) -> Option<&Stored> {
        self.matches().nth(self.selected)
    }

    pub fn next(&mut self) {
        if self.matches().nth(self.selected + 1).is_some() {
            self.selected += 1;
        }
    }

    pub fn previous(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    /// The sessions around the chosen one, at most `limit`. `shown` is the
    /// one the person is in.
    pub fn lines(&self, shown: Option<&str>, limit: usize) -> Vec<Line> {
        let first = (self.selected + 1).saturating_sub(limit);

        let column = match self.everywhere {
            true => self.matches().map(|stored| width(&name(stored))).max(),
            false => None,
        };

        let mut lines: Vec<Line> = self
            .matches()
            .enumerate()
            .skip(first)
            .take(limit)
            .map(|(index, stored)| {
                let (mark, style) = match index == self.selected {
                    true => ("› ", CHOSEN),
                    false => ("  ", Style::PLAIN),
                };

                let mut line = Line::of(mark, style);

                line.push(format!("{:>4}  ", ago(stored.used)), Style::DIM);

                if let Some(column) = column {
                    let name = name(stored);
                    let blank = column.min(DIR_COLUMNS).saturating_sub(width(&name));

                    line.push(format!("{name}{}  ", " ".repeat(blank)), Style::DIM);
                }

                line.push(clean(&first_line(&stored.title)), style);

                if shown == Some(stored.id.as_str()) {
                    line.push("  this one", Style::DIM);
                } else if stored.in_use {
                    line.push("  in use", Style::DIM);
                }

                line
            })
            .collect();

        if lines.is_empty() {
            let none = match (self.listed.is_empty(), self.everywhere) {
                (false, _) => "  No matching sessions",
                (true, false) => "  No sessions in this directory yet",
                (true, true) => "  No sessions yet",
            };

            lines.push(Line::of(none, Style::DIM));
        }

        lines
    }

    /// What the keys do, and where the chosen one works when that is not
    /// known.
    pub fn status(&self) -> String {
        let other = match self.everywhere {
            true => "this directory",
            false => "every directory",
        };

        let mut status = format!("enter open · tab {other} · esc cancel");

        if self.everywhere
            && let Some(chosen) = self.chosen()
        {
            status.push_str(&format!(" · {}", clean(&chosen.dir).replace('\n', " ")));
        }

        status
    }
}

/// What the directory of a session is called, which tells the projects
/// apart in less room than its path.
fn name(stored: &Stored) -> String {
    let name = Path::new(&stored.dir)
        .file_name()
        .map_or_else(|| stored.dir.clone(), |name| name.display().to_string());

    Line::of(clean(&name).replace('\n', " "), Style::DIM)
        .cut(DIR_COLUMNS)
        .plain()
}

/// How long ago a session was used, in its largest unit.
fn ago(used: SystemTime) -> String {
    let minutes = used.elapsed().unwrap_or_default().as_secs() / 60;

    match minutes {
        0 => "now".to_string(),
        1..60 => format!("{minutes}m"),
        60..1440 => format!("{}h", minutes / 60),
        _ => format!("{}d", minutes / 1440),
    }
}
