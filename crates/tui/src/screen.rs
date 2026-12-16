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
        execute!(screen.out, EnterAlternateScreen)?;

        // A terminal that does not know one of these goes on without it.
        // What it tells of the keys is of the screen it is asked on, so it
        // is asked on this one.
        let _ = execute!(screen.out, EnableBracketedPaste);
        let _ = execute!(screen.out, EnableMouseCapture);

        let _ = execute!(
            screen.out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        );

        Ok(screen)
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
