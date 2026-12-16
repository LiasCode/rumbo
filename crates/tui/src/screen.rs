//! The bottom of the terminal, which is the only part this front end draws
//! over. What is finished is written above it once and is the terminal's
//! from then on, so scrolling, selecting, and searching the conversation are
//! what they always are there.

use std::io::{self, Write};

use crossterm::cursor::{Hide, MoveToColumn, MoveUp, Show};
use crossterm::queue;
use crossterm::style::{Attribute, Print, ResetColor, SetAttribute, SetForegroundColor};
use crossterm::terminal::{BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate};

use crate::text::Line;

/// What is drawn over each time.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Live {
    pub lines: Vec<Line>,
    /// Where the cursor is: the line, and the column.
    pub cursor: (usize, usize),
}

pub(crate) struct Screen<O> {
    out: O,
    columns: usize,
    rows: usize,
    drawn: Live,
}

impl<O: Write> Screen<O> {
    pub fn new(out: O, (columns, rows): (u16, u16)) -> Self {
        Self {
            out,
            columns: usize::from(columns).max(2),
            rows: usize::from(rows).max(2),
            drawn: Live::default(),
        }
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

    /// Takes the new size of the terminal, which folded what was drawn by
    /// itself when it became narrower: the lines above the cursor may take
    /// more rows than before.
    pub fn resize(&mut self, (columns, rows): (u16, u16)) {
        self.columns = usize::from(columns).max(2);
        self.rows = usize::from(rows).max(2);

        let (line, column) = self.drawn.cursor;

        let above: usize = self.drawn.lines[..line.min(self.drawn.lines.len())]
            .iter()
            .map(|line| line.width().max(1).div_ceil(self.columns))
            .sum();

        // What is drawn next differs from this, so it is drawn.
        self.drawn = Live {
            lines: Vec::new(),
            cursor: (above + column / self.columns, 0),
        };
    }

    /// Writes `above`, which stays, and draws `live` under it, in place of
    /// what was drawn before.
    pub fn draw(&mut self, above: &[Line], mut live: Live) -> io::Result<()> {
        let width = self.width();

        // What does not fit is left out from the top: the cursor, which is
        // where the person writes, is at the bottom.
        let over = live.lines.len().saturating_sub(self.rows - 1);

        live.lines.drain(..over);
        live.cursor.0 = live.cursor.0.saturating_sub(over);
        live.lines = live.lines.into_iter().map(|line| line.cut(width)).collect();

        if above.is_empty() && live == self.drawn {
            return Ok(());
        }

        queue!(self.out, BeginSynchronizedUpdate, Hide)?;
        self.clear()?;

        for line in above {
            self.write(line)?;
            queue!(self.out, Print("\r\n"))?;
        }

        for (index, line) in live.lines.iter().enumerate() {
            if index > 0 {
                queue!(self.out, Print("\r\n"))?;
            }

            self.write(line)?;
        }

        let (line, column) = live.cursor;

        self.up(live.lines.len().saturating_sub(line + 1))?;

        queue!(
            self.out,
            MoveToColumn(column.min(width) as u16),
            Show,
            EndSynchronizedUpdate
        )?;

        self.drawn = live;

        self.out.flush()
    }

    /// Writes `above` and leaves nothing drawn under it, with the cursor
    /// where a shell goes on.
    pub fn finish(&mut self, above: &[Line]) -> io::Result<()> {
        self.clear()?;

        for line in above {
            self.write(line)?;
            queue!(self.out, Print("\r\n"))?;
        }

        queue!(self.out, Show)?;

        self.out.flush()
    }

    /// Takes out what is drawn, and leaves the cursor where it started.
    fn clear(&mut self) -> io::Result<()> {
        self.up(self.drawn.cursor.0)?;
        self.drawn = Live::default();

        queue!(self.out, MoveToColumn(0), Clear(ClearType::FromCursorDown))
    }

    /// Moves up, which by no rows is written as nothing: a terminal takes a
    /// move by zero as one by one.
    fn up(&mut self, rows: usize) -> io::Result<()> {
        if rows == 0 {
            return Ok(());
        }

        queue!(self.out, MoveUp(rows as u16))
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

            queue!(self.out, Print(&span.text))?;

            if style != crate::text::Style::PLAIN {
                queue!(self.out, SetAttribute(Attribute::Reset), ResetColor)?;
            }
        }

        Ok(())
    }
}
