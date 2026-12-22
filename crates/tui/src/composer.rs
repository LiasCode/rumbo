//! Where the person writes.

use std::collections::VecDeque;
use std::ops::Range;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_segmentation::UnicodeSegmentation;

use crate::text::width;

/// Only the main draft has an edit log. Answers can contain secrets.
#[derive(Debug, Default)]
struct Edits {
    undo: VecDeque<Change>,
    redo: Vec<Change>,
}

#[derive(Debug)]
struct Change {
    start: usize,
    removed: String,
    inserted: String,
    cursor: usize,
    pastes: Vec<Range<usize>>,
}

/// A text being written, and where in it.
#[derive(Debug, Default)]
pub(crate) struct Composer {
    text: String,
    /// The byte the cursor is before, which is never inside a character.
    at: usize,
    edits: Option<Edits>,
    pastes: Vec<Range<usize>>,
    expanded: bool,
}

impl Composer {
    pub fn draft() -> Self {
        Self {
            edits: Some(Edits::default()),
            ..Self::default()
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn move_to_end(&mut self) {
        self.at = self.text.len();
    }

    pub fn at_end(&self) -> bool {
        self.at == self.text.len()
    }

    /// Writes `text` in place of everything, with the cursor after it.
    pub fn set(&mut self, text: impl Into<String>) {
        self.replace(0..self.text.len(), &text.into());
    }

    /// Takes the text out, leaving none.
    pub fn take(&mut self) -> String {
        self.at = 0;
        self.pastes.clear();
        self.expanded = false;
        if let Some(edits) = &mut self.edits {
            *edits = Edits::default();
        }

        std::mem::take(&mut self.text)
    }

    pub fn paste(&mut self, text: &str) {
        let start = self.at;
        self.insert(text);

        if text.lines().count() > 8 || text.len() > 1024 {
            let index = self.pastes.partition_point(|range| range.start < start);
            self.pastes.insert(index, start..self.at);
        }
    }

    pub fn toggle_pastes(&mut self) {
        if !self.pastes.is_empty() {
            self.expanded = !self.expanded;
        }
    }

    pub fn complete_path(&mut self, at: usize, path: &str) {
        let reference = if path.contains(char::is_whitespace) {
            format!("\"{path}\" ")
        } else {
            format!("{path} ")
        };
        self.replace(at..self.text.len(), &reference);
    }

    pub fn insert(&mut self, text: &str) {
        self.replace(self.at..self.at, text);
    }

    fn replace(&mut self, range: Range<usize>, text: &str) {
        if self.text[range.clone()] == *text {
            self.at = range.end;
            return;
        }

        if let Some(edits) = &mut self.edits {
            edits.redo.clear();
            if edits.undo.len() == 100 {
                edits.undo.pop_front();
            }

            edits.undo.push_back(Change {
                start: range.start,
                removed: self.text[range.clone()].to_owned(),
                inserted: text.to_owned(),
                cursor: self.at,
                pastes: self.pastes.clone(),
            });
        }

        // Editing inside a paste turns it into ordinary visible text.
        self.pastes.retain_mut(|paste| {
            if paste.start >= range.end {
                paste.start = paste.start - range.len() + text.len();
                paste.end = paste.end - range.len() + text.len();
                true
            } else {
                paste.end <= range.start
            }
        });

        self.at = range.start + text.len();
        self.text.replace_range(range, text);
    }

    pub fn undo(&mut self, redo: bool) {
        let Some(edits) = &mut self.edits else {
            return;
        };
        let change = if redo {
            edits.redo.pop()
        } else {
            edits.undo.pop_back()
        };
        let Some(mut change) = change else {
            return;
        };

        let end = change.start + change.inserted.len();
        self.text.replace_range(change.start..end, &change.removed);
        std::mem::swap(&mut self.at, &mut change.cursor);
        std::mem::swap(&mut self.pastes, &mut change.pastes);
        std::mem::swap(&mut change.removed, &mut change.inserted);

        if redo {
            edits.undo.push_back(change);
        } else {
            edits.redo.push(change);
        }
    }

    pub fn backspace(&mut self) {
        if !self.expanded
            && let Some(paste) = self.pastes.iter().find(|paste| paste.end == self.at)
        {
            self.remove_to(paste.start);
        } else {
            self.remove_to(self.before());
        }
    }

    pub fn delete(&mut self) {
        let end = if !self.expanded
            && let Some(paste) = self.pastes.iter().find(|paste| paste.start == self.at)
        {
            paste.end
        } else {
            self.after()
        };

        self.replace(self.at..end, "");
    }

    pub fn left(&mut self) {
        self.at = self.before();
    }

    pub fn right(&mut self) {
        self.at = self.after();
    }

    pub fn word_left(&mut self) {
        self.at = self.word_before();
    }

    pub fn word_right(&mut self) {
        let rest = &self.text[self.at..];
        let spaces = rest.len() - rest.trim_start().len();
        let word = rest[spaces..].find(char::is_whitespace);

        self.at += word.map_or(rest.len(), |word| spaces + word);
    }

    pub fn home(&mut self) {
        self.at = self.line_start();
    }

    pub fn end(&mut self) {
        self.at = self.line_end();
    }

    pub fn delete_word(&mut self) {
        self.remove_to(self.word_before());
    }

    pub fn delete_to_start(&mut self) {
        self.remove_to(self.line_start());
    }

    pub fn delete_to_end(&mut self) {
        let end = self.line_end();

        self.replace(self.at..end, "");
    }

    /// Moves to the line above, and says whether there is one.
    pub fn up(&mut self) -> bool {
        let start = self.line_start();

        if start == 0 {
            return false;
        }

        let column = width(&self.text[start..self.at]);

        self.at = start - 1;
        self.at = self.line_start();
        self.go_to_column(column);

        true
    }

    /// Moves to the line below, and says whether there is one.
    pub fn down(&mut self) -> bool {
        let column = width(&self.text[self.line_start()..self.at]);
        let end = self.line_end();

        if end == self.text.len() {
            return false;
        }

        self.at = end + 1;
        self.go_to_column(column);

        true
    }

    /// The text as rows of at most `limit` columns, and where the cursor is
    /// in them: the row, and the column. A row is cut wherever it is full,
    /// so what is written does not jump from one to another.
    pub fn rows(&self, limit: usize) -> (Vec<String>, (usize, usize)) {
        if !self.expanded && !self.pastes.is_empty() {
            let mut preview = Self::default();
            let mut from = 0;
            let mut cursor = self.at;

            for range in &self.pastes {
                if range.start < self.at && self.at < range.end {
                    continue;
                }

                preview.text.push_str(&self.text[from..range.start]);
                let lines = self.text[range.clone()].lines().count();
                let unit = if lines == 1 { "line" } else { "lines" };
                let label = format!("[Pasted · {lines} {unit} · ctrl+p]");
                preview.text.push_str(&label);
                if self.at >= range.end {
                    cursor = cursor - range.len() + label.len();
                }
                from = range.end;
            }

            preview.text.push_str(&self.text[from..]);
            preview.at = cursor;
            return preview.rows(limit);
        }

        let limit = limit.max(1);
        let mut rows = vec![String::new()];
        let mut used = 0;
        let mut cursor = (0, 0);

        for (at, piece) in self.text.grapheme_indices(true) {
            let wide = width(piece);

            if piece != "\n" && used + wide > limit {
                rows.push(String::new());
                used = 0;
            }

            if at == self.at {
                cursor = (rows.len() - 1, used);
            }

            if piece == "\n" {
                rows.push(String::new());
                used = 0;

                continue;
            }

            if let Some(row) = rows.last_mut() {
                row.push_str(piece);
            }

            used += wide;
        }

        if self.at_end() {
            if used >= limit {
                rows.push(String::new());
                used = 0;
            }

            cursor = (rows.len() - 1, used);
        }

        (rows, cursor)
    }

    fn before(&self) -> usize {
        let last = self.text[..self.at].grapheme_indices(true).next_back();

        last.map_or(0, |(at, _)| at)
    }

    fn after(&self) -> usize {
        let next = self.text[self.at..].graphemes(true).next();

        self.at + next.map_or(0, str::len)
    }

    fn word_before(&self) -> usize {
        let written = self.text[..self.at].trim_end();

        written
            .char_indices()
            .rev()
            .find(|(_, each)| each.is_whitespace())
            .map_or(0, |(at, each)| at + each.len_utf8())
    }

    fn line_start(&self) -> usize {
        self.text[..self.at].rfind('\n').map_or(0, |at| at + 1)
    }

    fn line_end(&self) -> usize {
        let rest = self.text[self.at..].find('\n');

        rest.map_or(self.text.len(), |at| self.at + at)
    }

    /// Moves along the line the cursor starts, to `column` or to its end.
    fn go_to_column(&mut self, column: usize) {
        let line = &self.text[self.at..self.line_end()];
        let mut used = 0;
        let mut moved = 0;

        for piece in line.graphemes(true) {
            if used + width(piece) > column {
                break;
            }

            used += width(piece);
            moved += piece.len();
        }

        self.at += moved;
    }

    fn remove_to(&mut self, start: usize) {
        self.replace(start..self.at, "");
    }
}

/// Takes a key that writes, or moves in what is written, and says whether
/// it is one.
pub(crate) fn edit(composer: &mut Composer, key: KeyEvent) -> bool {
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);

    match key.code {
        KeyCode::Backspace if control || alt => composer.delete_word(),
        KeyCode::Backspace => composer.backspace(),
        KeyCode::Delete => composer.delete(),
        KeyCode::Left if control || alt => composer.word_left(),
        KeyCode::Right if control || alt => composer.word_right(),
        KeyCode::Left => composer.left(),
        KeyCode::Right => composer.right(),
        KeyCode::Home => composer.home(),
        KeyCode::End => composer.end(),

        KeyCode::Char('a') if control => composer.home(),
        KeyCode::Char('e') if control => composer.end(),
        KeyCode::Char('u') if control => composer.delete_to_start(),
        KeyCode::Char('k') if control => composer.delete_to_end(),
        KeyCode::Char('w') if control => composer.delete_word(),
        KeyCode::Char('b') if alt => composer.word_left(),
        KeyCode::Char('f') if alt => composer.word_right(),

        // Windows tells the right Alt, which writes signs such as @, as
        // both keys at once.
        KeyCode::Char(each) if control == alt => composer.insert(each.encode_utf8(&mut [0; 4])),

        _ => return false,
    }

    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(text: &str) -> Composer {
        let mut composer = Composer::default();

        composer.set(text);

        composer
    }

    #[test]
    fn folded_pastes_follow_edits_and_never_replace_the_text() {
        let mut draft = Composer::draft();
        let pasted = "λ\n".repeat(10);
        draft.paste(&pasted);
        draft.insert(" — ");
        draft.paste(&pasted);
        assert_eq!(draft.rows(100).0[0].matches("[Pasted").count(), 2);

        draft.left();
        draft.insert("!");
        assert_eq!(draft.rows(100).0[0].matches("[Pasted").count(), 1);
        draft.undo(false);
        draft.move_to_end();
        assert_eq!(draft.rows(100).0[0].matches("[Pasted").count(), 2);

        draft.insert("?");
        draft.undo(true);
        assert_eq!(draft.take(), format!("{pasted} — {pasted}?"));
        draft.undo(false);
        assert!(draft.is_empty());
    }

    #[test]
    fn a_text_is_changed_where_the_cursor_is() {
        let mut composer = written("fix thé test");

        composer.word_left();
        composer.backspace();
        composer.backspace();
        composer.insert("e");
        assert_eq!(composer.text(), "fix thetest");

        composer.home();
        composer.right();
        composer.delete();
        assert_eq!(composer.text(), "fx thetest");

        composer.word_right();
        composer.delete_to_end();
        assert_eq!(composer.text(), "fx");

        composer.insert(" the test  ");
        composer.delete_word();
        assert_eq!(composer.text(), "fx the ");

        composer.delete_to_start();
        assert!(composer.is_empty());

        // Nothing is left to move over or to take out.
        composer.backspace();
        composer.delete();
        composer.left();
        composer.right();
        assert!(composer.is_empty());

        // What a person sees as one character is one.
        let mut composer = written("a👩‍👩‍👧");

        composer.backspace();
        assert_eq!(composer.take(), "a");
        assert!(composer.is_empty());
    }

    #[test]
    fn the_cursor_goes_from_line_to_line() {
        let mut composer = written("first line\nab\nthird");

        assert!(composer.up());
        assert!(composer.up());
        assert!(!composer.up());

        composer.insert("|");
        assert_eq!(composer.text(), "fi|rst line\nab\nthird");

        assert!(composer.down());
        assert!(composer.down());
        assert!(!composer.down());

        composer.insert("|");
        assert_eq!(composer.text(), "fi|rst line\nab\nth|ird");
    }

    #[test]
    fn a_text_is_shown_in_rows_with_the_cursor_in_its_place() {
        assert_eq!(written("").rows(4), (vec![String::new()], (0, 0)));

        let rows = |rows: &[&str]| rows.iter().map(|row| row.to_string()).collect::<Vec<_>>();

        assert_eq!(
            written("abcdef\n日本語").rows(4),
            (rows(&["abcd", "ef", "日本", "語"]), (3, 2))
        );

        // After a row that is full, the cursor is on the next.
        assert_eq!(written("abcd").rows(4), (rows(&["abcd", ""]), (1, 0)));

        let mut composer = written("abcdef");

        composer.left();
        composer.left();
        assert_eq!(composer.rows(4), (rows(&["abcd", "ef"]), (1, 0)));
    }
}
