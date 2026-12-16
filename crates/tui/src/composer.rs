//! Where the person writes.

use unicode_segmentation::UnicodeSegmentation;

use crate::text::width;

/// A text being written, and where in it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Composer {
    text: String,
    /// The byte the cursor is before, which is never inside a character.
    at: usize,
}

impl Composer {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn at_end(&self) -> bool {
        self.at == self.text.len()
    }

    /// Writes `text` in place of everything, with the cursor after it.
    pub fn set(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.at = self.text.len();
    }

    /// Takes the text out, leaving none.
    pub fn take(&mut self) -> String {
        self.at = 0;

        std::mem::take(&mut self.text)
    }

    pub fn insert(&mut self, text: &str) {
        self.text.insert_str(self.at, text);
        self.at += text.len();
    }

    pub fn backspace(&mut self) {
        self.remove_to(self.before());
    }

    pub fn delete(&mut self) {
        let end = self.after();

        self.text.replace_range(self.at..end, "");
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

        self.text.replace_range(self.at..end, "");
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
        self.text.replace_range(start..self.at, "");
        self.at = start;
    }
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
