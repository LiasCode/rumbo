//! What can go where the person is writing a command: the commands there
//! are, or the values of a parameter.

use crossterm::style::Color;
use rumbo_client::wire::Item;

use crate::composer::Composer;
use crate::text::{Line, Style, clean, width};

/// How many of them are shown at once, when there is room.
const ROWS: usize = 8;

/// The most columns the values take, so what describes them is seen.
const VALUE_COLUMNS: usize = 40;

pub(crate) const CHOSEN: Style = Style {
    bold: true,
    ..Style::color(Color::Cyan)
};

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Entry {
    pub value: String,
    detail: String,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Menu {
    entries: Vec<Entry>,
    chosen: Option<usize>,
    /// The byte of the line what is chosen is written from.
    pub at: usize,
    pub file: bool,
}

impl Menu {
    /// Those of `items` that go with what is `typed`, the ones that start
    /// with it first, or nothing when none does. While nothing is typed of
    /// a value none is chosen, so one is not taken by mistake.
    pub fn of(items: impl IntoIterator<Item = Item>, typed: &str, at: usize) -> Option<Self> {
        Self::matching(items, typed, at, false)
    }

    pub fn commands(items: impl IntoIterator<Item = Item>, typed: &str) -> Option<Self> {
        Self::matching(items, typed, 1, true)
    }

    pub fn files(items: impl IntoIterator<Item = Item>, typed: &str, at: usize) -> Option<Self> {
        let mut menu = Self::matching(items, typed, at, true)?;
        menu.file = true;
        Some(menu)
    }

    fn matching(
        items: impl IntoIterator<Item = Item>,
        typed: &str,
        at: usize,
        fuzzy: bool,
    ) -> Option<Self> {
        let typed = typed.to_lowercase();
        let mut starting = Vec::new();
        let mut having = Vec::new();
        let mut approximate = Vec::new();

        for item in items {
            let value = item.value.to_lowercase();

            let details: Vec<&str> = [&item.label, &item.description]
                .into_iter()
                .map(|detail| detail.trim())
                .filter(|detail| !detail.is_empty())
                .collect();

            let entry = Entry {
                detail: clean(&details.join("  ")).replace('\n', " "),
                value: item.value,
            };

            if fuzzy && value == typed {
                starting.insert(0, entry);
            } else if value.starts_with(&typed) {
                starting.push(entry);
            } else if value.contains(&typed) || item.label.to_lowercase().contains(&typed) {
                having.push(entry);
            } else if fuzzy {
                let mut letters = value.chars();
                if typed
                    .chars()
                    .all(|wanted| letters.any(|letter| letter == wanted))
                {
                    approximate.push(entry);
                }
            }
        }

        starting.append(&mut having);
        starting.append(&mut approximate);

        (!starting.is_empty()).then(|| Self {
            entries: starting,
            chosen: (fuzzy || !typed.is_empty()).then_some(0),
            file: false,
            at,
        })
    }

    pub fn chosen(&self) -> Option<&Entry> {
        self.entries.get(self.chosen?)
    }

    pub fn next(&mut self) {
        self.chosen = Some(match self.chosen {
            Some(chosen) => (chosen + 1) % self.entries.len(),
            None => 0,
        });
    }

    pub fn previous(&mut self) {
        self.chosen = Some(match self.chosen {
            Some(chosen) if chosen > 0 => chosen - 1,
            _ => self.entries.len() - 1,
        });
    }

    /// The entries around the chosen one, at most `limit`.
    pub fn lines(&self, limit: usize) -> Vec<Line> {
        let rows = limit.min(ROWS);
        let chosen = self.chosen.unwrap_or(0);
        let first = (chosen + 1).saturating_sub(rows);

        let column = if self.file {
            // File entries have no description to align.
            0
        } else {
            self.entries
                .iter()
                .map(|entry| width(&entry.value))
                .max()
                .unwrap_or(0)
                .min(VALUE_COLUMNS)
        };

        let mut lines: Vec<Line> = self
            .entries
            .iter()
            .enumerate()
            .skip(first)
            .take(rows)
            .map(|(index, entry)| {
                let value = clean(&entry.value);
                let blank = " ".repeat(column.saturating_sub(width(&value)) + 2);
                let chosen = self.chosen == Some(index);

                let line = match chosen {
                    true => Line::of(format!("› {value}"), CHOSEN),
                    false => Line::of(format!("  {value}"), Style::PLAIN),
                };

                match entry.detail.as_str() {
                    "" => line,
                    detail => line.with(format!("{blank}{detail}"), Style::DIM),
                }
            })
            .collect();

        if self.entries.len() > rows {
            let all = self.entries.len();

            let place = match self.chosen {
                Some(chosen) => format!("  {} of {all}", chosen + 1),
                None => format!("  {all} in all"),
            };

            lines.push(Line::of(place, Style::DIM));
        }

        lines
    }
}

#[derive(Default)]
pub(crate) struct Search {
    pub query: Composer,
    pub selected: usize,
}

impl Search {
    pub fn matches<'a>(&self, asked: &'a [String]) -> impl Iterator<Item = &'a String> {
        let query = self.query.text().to_lowercase();
        asked
            .iter()
            .filter(move |text| query.is_empty() || text.to_lowercase().contains(&query))
    }

    pub fn lines(&self, asked: &[String], limit: usize) -> Vec<Line> {
        let first = (self.selected + 1).saturating_sub(limit);
        let mut lines = Vec::new();
        for (index, text) in self.matches(asked).enumerate().skip(first).take(limit) {
            let preview = clean(text).replace('\n', " ↵ ");
            let line = if index == self.selected {
                Line::of("› ", CHOSEN).with(preview, Style::BOLD)
            } else {
                Line::of(format!("  {preview}"), Style::DIM)
            };
            lines.push(line);
        }

        if lines.is_empty() {
            lines.push(Line::of("  No matching messages", Style::DIM));
        }

        lines
    }
}
