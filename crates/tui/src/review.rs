//! A stable view for reading and selecting while the live transcript grows.

use std::ops::RangeInclusive;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::composer::{Composer, edit};
use crate::text::{Line, Style, fold};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Mark {
    #[default]
    None,
    User,
    Error,
}

struct Entry {
    piece: usize,
    mark: Mark,
    text: String,
}

pub(crate) enum Action {
    Stay,
    Close,
    Follow,
    Jump(usize, usize),
    Copy(String),
}

#[derive(Default)]
pub(crate) struct Review {
    entries: Vec<Entry>,
    current: usize,
    anchor: Option<usize>,
    query: Composer,
    searching: bool,
    matches: Vec<usize>,
    notice: Option<&'static str>,
    width: usize,
    starts: Vec<usize>,
    rows: Vec<Line>,
    offset: usize,
}

impl Review {
    pub fn push(&mut self, piece: usize, mark: Mark, text: String) {
        self.entries.push(Entry { piece, mark, text });
    }

    pub fn open(&mut self, piece: Option<usize>, searching: bool) {
        if self.entries.is_empty() {
            self.push(0, Mark::None, String::new());
        }

        self.current = piece
            .and_then(|at| self.entries.iter().position(|entry| entry.piece == at))
            .unwrap_or(self.entries.len() - 1);
        self.searching = searching;
    }

    fn selection(&self) -> RangeInclusive<usize> {
        let anchor = self.anchor.unwrap_or(self.current);
        anchor.min(self.current)..=anchor.max(self.current)
    }

    fn find(&mut self) {
        self.matches.clear();
        let query = self.query.text().to_lowercase();
        if query.is_empty() {
            return;
        }

        for (index, entry) in self.entries.iter().enumerate() {
            if entry.text.to_lowercase().contains(&query) {
                self.matches.push(index);
            }
        }

        if let Some(last) = self.matches.last() {
            self.current = *last;
            self.offset = 0;
        }
    }

    pub fn paste(&mut self, text: &str) {
        if self.searching {
            self.query.insert(text.lines().next().unwrap_or_default());
            self.find();
        }
    }

    fn next_match(&mut self, backwards: bool) {
        let count = self.matches.len();
        if count == 0 {
            return;
        }

        let next = if backwards {
            (self.matches.partition_point(|at| *at < self.current) + count - 1) % count
        } else {
            self.matches.partition_point(|at| *at <= self.current) % count
        };
        self.current = self.matches[next];
        self.offset = 0;
    }

    fn jump(&mut self, mark: Mark, backwards: bool) {
        let count = self.entries.len();
        for step in 1..=count {
            let distance = if backwards { count - step } else { step };
            let at = (self.current + distance) % count;
            if self.entries[at].mark == mark {
                self.current = at;
                self.offset = 0;
                return;
            }
        }

        self.notice = Some(if mark == Mark::User {
            "No user messages"
        } else {
            "No errors"
        });
    }

    pub fn scroll(&mut self, by: isize) {
        if self.rows.is_empty() {
            return;
        }

        let row = (self.starts[self.current] + self.offset)
            .saturating_add_signed(by)
            .min(self.rows.len() - 1);
        self.current = self.starts.partition_point(|start| *start <= row) - 1;
        self.offset = row - self.starts[self.current];
    }

    pub fn key(&mut self, key: KeyEvent, page: isize) -> Action {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        self.notice = None;
        match key.code {
            KeyCode::Esc => return Action::Close,
            KeyCode::Char('c') if control => return Action::Close,
            KeyCode::End if control => return Action::Follow,
            KeyCode::Char('f') if control => self.searching = true,
            KeyCode::Up if self.searching => self.next_match(true),
            KeyCode::Down if self.searching => self.next_match(false),
            KeyCode::Enter if self.searching => self.searching = false,
            _ if self.searching => {
                if edit(&mut self.query, key) {
                    self.find();
                }
            }
            KeyCode::Enter => {
                let piece = self.entries[self.current].piece;
                let first = self.entries.partition_point(|entry| entry.piece < piece);
                return Action::Jump(piece, self.current - first);
            }
            KeyCode::Char('/') => self.searching = true,
            KeyCode::Char('n' | 'N') => self.next_match(key.code == KeyCode::Char('N')),
            KeyCode::Char('u' | 'U') => self.jump(Mark::User, key.code == KeyCode::Char('U')),
            KeyCode::Char('e' | 'E') => self.jump(Mark::Error, key.code == KeyCode::Char('E')),
            KeyCode::Up => self.scroll(-1),
            KeyCode::Down => self.scroll(1),
            KeyCode::PageUp => self.scroll(-page),
            KeyCode::PageDown => self.scroll(page),
            KeyCode::Home => self.scroll(isize::MIN),
            KeyCode::End => self.scroll(isize::MAX),
            KeyCode::Char('v') => {
                if self.anchor.take().is_none() {
                    self.anchor = Some(self.current);
                }
            }
            KeyCode::Char('y') if key.modifiers.is_empty() => {
                let lines: Vec<_> = self.entries[self.selection()]
                    .iter()
                    .map(|entry| entry.text.as_str())
                    .collect();
                let text = lines.join("\n");
                if text.is_empty() {
                    self.notice = Some("Empty selection");
                } else {
                    self.notice = Some("Copy requested · requires terminal OSC 52 support");
                    return Action::Copy(text);
                }
            }
            _ => {}
        }

        Action::Stay
    }

    fn layout(&mut self, width: usize) {
        if self.width == width {
            return;
        }

        self.width = width;
        self.starts.clear();
        self.rows.clear();
        self.offset = 0;
        for entry in &self.entries {
            self.starts.push(self.rows.len());
            let style = match entry.mark {
                Mark::User => Style::BOLD,
                Mark::Error => Style::color(crossterm::style::Color::Red),
                Mark::None => Style::PLAIN,
            };
            self.rows.extend(fold(&Line::of(&entry.text, style), width));
        }
    }

    pub fn draw(&mut self, width: usize, height: usize) -> (Vec<Line>, (usize, usize)) {
        self.layout(width);
        let room = height.saturating_sub(2);
        let at = self.starts[self.current] + self.offset;
        let top = at
            .saturating_sub(room / 2)
            .min(self.rows.len().saturating_sub(room));
        let mut lines = Vec::new();
        let selected = self.selection();
        for row in top..(top + room).min(self.rows.len()) {
            let index = self.starts.partition_point(|start| *start <= row) - 1;
            let mut line = self.rows[row].clone();
            if selected.contains(&index) {
                if line.spans.is_empty() {
                    line.push(" ", Style::PLAIN);
                }
                for span in &mut line.spans {
                    span.style.reverse = true;
                }
            }
            lines.push(line);
        }
        lines.resize(room, Line::default());

        let status = if self.searching {
            let position = self.matches.partition_point(|index| *index <= self.current);
            format!(
                "{position}/{} · ↑↓ matches · enter browse · esc close",
                self.matches.len()
            )
        } else if let Some(notice) = self.notice {
            notice.to_string()
        } else {
            format!(
                "Review {}/{} · u user · e error · v select · y copy · esc close",
                self.current + 1,
                self.entries.len()
            )
        };
        let mut cursor = (room, 0);
        if self.searching {
            let (rows, (row, column)) = self.query.rows(width.saturating_sub(2));
            lines.push(Line::of(format!("/ {}", rows[row]), Style::BOLD));
            cursor.1 = column + 2;
        } else {
            let hint = if self.anchor.is_some() {
                "Selecting lines · ↑↓ extend · v clear"
            } else {
                "/ search · n next match · enter jump · ctrl+end live"
            };
            lines.push(Line::of(hint, Style::DIM));
        }
        lines.push(Line::of(status, Style::BOLD));
        (lines, cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::Conversation;

    fn press(review: &mut Review, code: KeyCode) -> Action {
        review.key(KeyEvent::new(code, KeyModifiers::NONE), 10)
    }

    #[test]
    fn copies_selected_code_without_wrapping_or_terminal_marks() {
        let mut conversation = Conversation::new(12);
        conversation.text("```rust\nlet name = \"日\";\n    next();\n```\n");
        conversation.end_text();
        let mut review = conversation.review(false);
        review.draw(12, 8);
        press(&mut review, KeyCode::Char('v'));
        press(&mut review, KeyCode::Home);
        review.draw(50, 20);
        let Action::Copy(text) = press(&mut review, KeyCode::Char('y')) else {
            panic!("expected a copy request");
        };
        assert_eq!(text, "let name = \"日\";\n    next();");
    }

    #[test]
    fn error_jumps_include_tool_failures_and_wrap_in_both_directions() {
        let mut conversation = Conversation::new(30);
        conversation.error("first");
        conversation.tool_finished("bash", "failed", true);
        let mut review = conversation.review(false);
        press(&mut review, KeyCode::Char('e'));
        assert_eq!(review.entries[review.current].text, "first");
        press(&mut review, KeyCode::Char('E'));
        assert_eq!(review.entries[review.current].text, "✗ bash");
    }
}
