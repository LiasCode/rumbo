//! The terminal as this front end draws it: all of it, on the screen a
//! terminal keeps for programs that do so, which leaves what the person had
//! there as it was.

use std::io::{self, Write};

use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::style::{Attribute, Print, ResetColor, SetAttribute, SetForegroundColor};
use crossterm::terminal::{
    BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate, EnterAlternateScreen,
    LeaveAlternateScreen,
};
use crossterm::{execute, queue};

use crate::text::{Line, Style};

pub(crate) struct Screen<O: Write> {
    out: O,
    columns: usize,
    rows: usize,
    /// What each row has. A row that is not here has what nobody knows.
    drawn: Vec<Line>,
    /// Where the cursor is: the row, and the column.
    cursor: (usize, usize),
    left: bool,
}

impl<O: Write> Screen<O> {
    /// Takes the terminal, which is given back by leaving it.
    pub fn new(out: O, size: (u16, u16)) -> io::Result<Self> {
        let mut screen = Self {
            out,
            columns: 0,
            rows: 0,
            drawn: Vec::new(),
            cursor: (0, 0),
            left: false,
        };

        screen.resize(size);
        screen.enter()?;
        Ok(screen)
    }

    pub fn enter(&mut self) -> io::Result<()> {
        self.left = false;
        self.forget();
        execute!(self.out, EnterAlternateScreen)?;

        // A terminal that does not know one of these goes on without it.
        // What it tells of the keys is of the screen it is asked on, so it
        // is asked on this one.
        let _ = execute!(self.out, EnableBracketedPaste);
        let _ = execute!(self.out, EnableMouseCapture);

        let _ = execute!(
            self.out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        );

        Ok(())
    }

    /// How many columns a line can take. The last one is left free, since a
    /// terminal that fills it does not agree with others on where the
    /// cursor is.
    pub fn width(&self) -> usize {
        self.columns - 1
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Takes the new size of the terminal.
    pub fn resize(&mut self, (columns, rows): (u16, u16)) {
        self.columns = usize::from(columns).max(2);
        self.rows = usize::from(rows).max(1);
        self.forget();
    }

    /// Has every row drawn again, whatever it has now.
    pub fn forget(&mut self) {
        self.drawn.clear();
    }

    /// Draws `lines`, one in each row from the first, writing the rows that
    /// are not as they were.
    pub fn draw(&mut self, lines: Vec<Line>, cursor: (usize, usize)) -> io::Result<()> {
        let width = self.width();

        let lines: Vec<Line> = lines
            .into_iter()
            .chain(std::iter::repeat_with(Line::default))
            .take(self.rows)
            .map(|line| line.cut(width))
            .collect();

        if lines == self.drawn && cursor == self.cursor {
            return Ok(());
        }

        queue!(self.out, BeginSynchronizedUpdate, Hide)?;

        for (row, line) in lines.iter().enumerate() {
            if self.drawn.get(row) != Some(line) {
                queue!(self.out, MoveTo(0, row as u16))?;
                self.write(line)?;
                queue!(self.out, Clear(ClearType::UntilNewLine))?;
            }
        }

        let (row, column) = cursor;

        queue!(
            self.out,
            MoveTo(column.min(width) as u16, row.min(self.rows - 1) as u16),
            Show,
            EndSynchronizedUpdate
        )?;

        self.drawn = lines;
        self.cursor = cursor;

        self.out.flush()
    }

    /// OSC 52 is a write-only request; terminals can decline it silently.
    pub fn copy(&mut self, text: &str) -> io::Result<()> {
        let encoded = clipboard_payload(text.as_bytes());
        write!(self.out, "\x1b]52;c;{encoded}\x07")?;
        self.out.flush()
    }

    /// Gives the terminal back as it was, with `lines` after what it had.
    pub fn leave(&mut self, lines: &[Line]) -> io::Result<()> {
        self.left = true;

        let _ = execute!(self.out, PopKeyboardEnhancementFlags);
        let _ = execute!(self.out, DisableMouseCapture);
        let _ = execute!(self.out, DisableBracketedPaste);

        queue!(self.out, LeaveAlternateScreen, Show)?;

        for line in lines {
            self.write(line)?;
            queue!(self.out, Print("\r\n"))?;
        }

        self.out.flush()
    }

    fn write(&mut self, line: &Line) -> io::Result<()> {
        for span in &line.spans {
            let style = span.style;

            // The color goes first: where colors are turned off, with
            // NO_COLOR, what sets one sets everything back.
            if let Some(color) = style.color {
                queue!(self.out, SetForegroundColor(color))?;
            }

            for (is_set, attribute) in [
                (style.bold, Attribute::Bold),
                (style.dim, Attribute::Dim),
                (style.italic, Attribute::Italic),
                (style.reverse, Attribute::Reverse),
            ] {
                if is_set {
                    queue!(self.out, SetAttribute(attribute))?;
                }
            }

            match &span.link {
                Some(address) => queue!(
                    self.out,
                    Print(format_args!(
                        "\u{1b}]8;;{address}\u{1b}\\{}\u{1b}]8;;\u{1b}\\",
                        span.text
                    ))
                )?,

                None => queue!(self.out, Print(&span.text))?,
            }

            if style != Style::PLAIN {
                queue!(self.out, SetAttribute(Attribute::Reset), ResetColor)?;
            }
        }

        Ok(())
    }
}

impl<O: Write> Drop for Screen<O> {
    fn drop(&mut self) {
        if !self.left {
            let _ = self.leave(&[]);
        }
    }
}

/// OSC 52 requires padded base64, not raw terminal text.
fn clipboard_payload(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let mut word = [0; 4];
        word[1..=chunk.len()].copy_from_slice(chunk);
        let bits = u32::from_be_bytes(word);
        for index in 0..4 {
            if index > chunk.len() {
                encoded.push('=');
            } else {
                let digit = (bits >> (18 - 6 * index)) & 63;
                encoded.push(ALPHABET[digit as usize] as char);
            }
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::clipboard_payload;

    #[test]
    fn clipboard_text_is_encoded_and_padded() {
        assert_eq!(clipboard_payload(b"f"), "Zg==");
        assert_eq!(clipboard_payload(b"fo"), "Zm8=");
        assert_eq!(clipboard_payload(b"foo"), "Zm9v");
        assert_eq!(clipboard_payload("日\n".as_bytes()), "5pelCg==");
    }
}
