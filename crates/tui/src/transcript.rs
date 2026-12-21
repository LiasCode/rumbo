//! What was written of the conversation, folded to fit the terminal, and
//! the part of it that is in view.

use std::sync::Arc;

use crate::markdown::Table;
use crate::text::{Line, hung};

/// The most columns of a line that is cut which are kept. No terminal is
/// wider, and what a tool returns can be a line with no end.
const WIDEST: usize = 1000;

/// A line as it was written, which takes the rows the terminal's width
/// makes it take.
#[derive(Debug, Clone, Default)]
pub(crate) struct Piece {
    /// What goes before it in its first row.
    first: Line,
    line: Line,
    fits: Fits,
}

/// What is done with a line that does not fit in a row.
#[derive(Debug, Clone)]
enum Fits {
    Table(Arc<Table>),
    /// It goes on in the next one, this much further in.
    Folded {
        hang: usize,
    },
    /// What does not fit is left out.
    Cut,
}

impl Default for Fits {
    fn default() -> Self {
        Self::Folded { hang: 0 }
    }
}

impl Piece {
    pub fn folded(first: Line, line: Line, hang: usize) -> Self {
        Self {
            first,
            line,
            fits: Fits::Folded { hang },
        }
    }

    pub fn table(first: Line, table: Arc<Table>) -> Self {
        Self {
            first,
            line: Line::default(),
            fits: Fits::Table(table),
        }
    }

    pub fn cut(line: Line) -> Self {
        Self {
            first: Line::default(),
            line: line.cut(WIDEST),
            fits: Fits::Cut,
        }
    }

    pub fn rows(&self, width: usize) -> Vec<Line> {
        match self.fits {
            Fits::Table(ref table) => table.render(&self.first, width),
            Fits::Folded { hang } => hung(&self.first, &self.line, hang, width),
            Fits::Cut => vec![self.line.clone().cut(width)],
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Transcript {
    width: usize,
    pieces: Vec<Piece>,
    /// The rows they take, and the one each starts at.
    rows: Vec<Line>,
    starts: Vec<usize>,

    /// The first row in view, unless it is the last ones that are, whatever
    /// is written.
    top: Option<usize>,
    /// How many rows were in view the last time, and of how many.
    height: usize,
    all: usize,
}

impl Transcript {
    pub fn new(width: usize) -> Self {
        Self {
            width,
            ..Self::default()
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn push(&mut self, piece: Piece) {
        self.starts.push(self.rows.len());
        self.rows.extend(piece.rows(self.width));
        self.pieces.push(piece);
    }

    /// Folds everything again to fit `width`, with the same line at the top
    /// of what is in view.
    pub fn resize(&mut self, width: usize) {
        if width == self.width {
            return;
        }

        let at = self.top.map(|top| {
            let piece = self.starts.partition_point(|start| *start <= top);

            piece.saturating_sub(1)
        });

        self.width = width;
        self.rows.clear();
        self.starts.clear();

        for piece in std::mem::take(&mut self.pieces) {
            self.push(piece);
        }

        self.top = at.and_then(|piece| self.starts.get(piece).copied());
    }

    /// Moves what is in view by so many rows, down when they are more than
    /// none. At the end it stays there, whatever is written next.
    pub fn scroll(&mut self, by: isize) {
        let last = self.all.saturating_sub(self.height);

        let to = self
            .top
            .unwrap_or(last)
            .min(last)
            .saturating_add_signed(by)
            .min(last);

        self.top = (to < last).then_some(to);
    }

    /// How much is moved at once, with some of what was in view still in it.
    pub fn page(&self) -> isize {
        self.height.saturating_sub(2).max(1) as isize
    }

    /// Goes back to the end.
    pub fn follow(&mut self) {
        self.top = None;
    }

    /// How many rows there are under those in view.
    pub fn below(&self) -> usize {
        self.top
            .map_or(0, |top| self.all.saturating_sub(top + self.height))
    }

    /// The rows in view when there is room for `height`, with `unfinished`
    /// after what is written.
    pub fn view(&mut self, unfinished: &[Line], height: usize) -> Vec<Line> {
        self.height = height;
        self.all = self.rows.len() + unfinished.len();
        self.scroll(0);

        let top = self.top.unwrap_or(self.all.saturating_sub(height));

        self.rows
            .iter()
            .chain(unfinished)
            .skip(top)
            .take(height)
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Style;

    fn transcript(lines: &[&str]) -> Transcript {
        let mut transcript = Transcript::new(10);

        for line in lines {
            transcript.push(written(line));
        }

        transcript
    }

    fn written(line: &str) -> Piece {
        Piece::folded(Line::default(), Line::of(line, Style::PLAIN), 0)
    }

    fn view(transcript: &mut Transcript, height: usize) -> Vec<String> {
        transcript
            .view(&[Line::of("now", Style::PLAIN)], height)
            .iter()
            .map(|line| line.spans.iter().map(|span| span.text.as_str()).collect())
            .collect()
    }

    #[test]
    fn the_end_is_in_view_until_the_person_goes_elsewhere() {
        let mut transcript = transcript(&["1", "2", "3", "4"]);

        assert_eq!(view(&mut transcript, 9), ["1", "2", "3", "4", "now"]);
        assert_eq!(view(&mut transcript, 2), ["4", "now"]);

        // What is written meanwhile does not move what they read.
        transcript.scroll(-2);
        assert_eq!(view(&mut transcript, 2), ["2", "3"]);
        transcript.push(written("5"));
        assert_eq!(view(&mut transcript, 2), ["2", "3"]);
        assert_eq!(transcript.below(), 3);

        transcript.scroll(-9);
        assert_eq!(view(&mut transcript, 2), ["1", "2"]);

        // Back at the end, it is followed again.
        transcript.scroll(9);
        transcript.push(written("6"));
        assert_eq!(view(&mut transcript, 2), ["6", "now"]);
        assert_eq!(transcript.below(), 0);
    }

    #[test]
    fn another_width_keeps_what_is_being_read_in_view() {
        let mut transcript = transcript(&["one two three four", "five six", "seven", "eight"]);

        assert_eq!(view(&mut transcript, 2), ["eight", "now"]);
        transcript.scroll(-2);
        assert_eq!(view(&mut transcript, 2), ["five six", "seven"]);

        transcript.resize(5);
        assert_eq!(view(&mut transcript, 3), ["five", "six", "seven"]);

        transcript.resize(20);
        assert_eq!(view(&mut transcript, 2), ["five six", "seven"]);
    }
}
