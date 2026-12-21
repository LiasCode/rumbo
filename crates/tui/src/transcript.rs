//! What was written of the conversation, folded to fit the terminal, and
//! the part of it that is in view.

use std::sync::Arc;

use crate::markdown::Table;
use crate::review::{Mark, Review};
use crate::text::{Line, hung};
use crate::tool::{self, Detail, Tool};

/// The most columns of a line that is cut which are kept. No terminal is
/// wider, and what a tool returns can be a line with no end.
const WIDEST: usize = 1000;

/// A line as it was written, which takes the rows the terminal's width
/// makes it take.
#[derive(Debug, Clone, Default)]
pub(crate) struct Piece {
    /// What goes before it in its first row.
    first: Line,
    mark: Mark,
    line: Line,
    fits: Fits,
}

/// What is done with a line that does not fit in a row.
#[derive(Debug, Clone)]
enum Fits {
    Tool(Box<Tool>),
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
    pub fn marked(mut self, mark: Mark) -> Self {
        self.mark = mark;
        self
    }

    pub fn folded(first: Line, line: Line, hang: usize) -> Self {
        Self {
            first,
            line,
            fits: Fits::Folded { hang },
            mark: Mark::None,
        }
    }

    pub fn table(first: Line, table: Arc<Table>) -> Self {
        Self {
            first,
            line: Line::default(),
            fits: Fits::Table(table),
            mark: Mark::None,
        }
    }

    pub fn cut(line: Line) -> Self {
        Self {
            first: Line::default(),
            line: line.cut(WIDEST),
            fits: Fits::Cut,
            mark: Mark::None,
        }
    }

    pub fn tool(tool: Tool) -> Self {
        Self {
            fits: Fits::Tool(Box::new(tool)),
            ..Self::default()
        }
    }

    pub fn rows(&self, width: usize, detail: Detail) -> Vec<Line> {
        match self.fits {
            Fits::Tool(ref tool) => tool.rows(width, detail),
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
    pub detail: Detail,
    consecutive_reads: usize,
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
        self.consecutive_reads = match &piece.fits {
            Fits::Tool(tool) if tool.compact_read(self.detail) => self.consecutive_reads + 1,
            _ => 0,
        };

        // The reads share a row, but keep their separate positions for expansion.
        if self.consecutive_reads > 1 {
            self.starts.push(self.rows.len() - 1);
            self.rows.pop();
            self.rows
                .push(tool::reads(self.consecutive_reads).cut(self.width));
        } else {
            self.starts.push(self.rows.len());
            self.rows.extend(piece.rows(self.width, self.detail));
        }

        self.pieces.push(piece);
    }

    /// Snapshot logical lines, not the terminal rows: neither wrapping nor
    /// a collapsed tool should hide a match or split copied code.
    pub fn review(&self, pending: &[Piece], searching: bool) -> Review {
        let mut review = Review::default();
        for (index, piece) in self.pieces.iter().chain(pending).enumerate() {
            match &piece.fits {
                Fits::Tool(tool) => {
                    let (heading, output, failed) = tool.review();
                    let mark = if failed { Mark::Error } else { Mark::None };
                    review.push(index, mark, heading.plain());
                    for line in output.lines() {
                        review.push(index, Mark::None, line.to_owned());
                    }
                }
                Fits::Table(table) => {
                    for line in table.render(&Line::default(), usize::MAX) {
                        review.push(index, Mark::None, line.plain());
                    }
                }
                _ => review.push(index, piece.mark, piece.line.plain()),
            }
        }

        let piece = self.top.map(|top| {
            self.starts
                .partition_point(|start| *start <= top)
                .saturating_sub(1)
        });
        review.open(piece, searching);
        review
    }

    pub fn jump(&mut self, piece: usize, line: usize) {
        let mut offset = 0;
        if line > 0
            && let Some(Piece {
                fits: Fits::Tool(tool),
                ..
            }) = self.pieces.get_mut(piece)
        {
            tool.detail = Some(Detail::Expanded);
            offset = tool.output_row(line, self.width);
            self.reflow();
        }

        self.top = self.starts.get(piece).map(|start| start + offset);
    }

    pub fn cycle_detail(&mut self) {
        self.detail = self.detail.next();
        for piece in &mut self.pieces {
            if let Fits::Tool(tool) = &mut piece.fits {
                tool.detail = None;
            }
        }

        self.reflow();
    }

    pub fn toggle_at(&mut self, row: usize) {
        let top = self.top.unwrap_or(self.all.saturating_sub(self.height));
        let at = top + row;
        if row >= self.height || at >= self.rows.len() {
            return;
        }

        let end = self.starts.partition_point(|start| *start <= at);
        let start = self
            .starts
            .partition_point(|start| *start < self.starts[end - 1]);
        if !matches!(self.pieces[start].fits, Fits::Tool(_)) {
            return;
        }

        for piece in &mut self.pieces[start..end] {
            if let Fits::Tool(tool) = &mut piece.fits {
                tool.toggle(self.detail);
            }
        }

        self.reflow();
        self.top = Some(self.starts[start].saturating_sub(row));
    }

    pub fn resize(&mut self, width: usize) {
        if width != self.width {
            self.width = width;
            self.reflow();
        }
    }

    fn reflow(&mut self) {
        let at = self.top.filter(|_| !self.starts.is_empty()).map(|top| {
            let piece = self
                .starts
                .partition_point(|start| *start <= top)
                .saturating_sub(1);
            (piece, top.saturating_sub(self.starts[piece]))
        });

        self.rows.clear();
        self.starts.clear();
        self.consecutive_reads = 0;

        for piece in std::mem::take(&mut self.pieces) {
            self.push(piece);
        }

        self.top = at.map(|(piece, offset)| {
            let end = self
                .starts
                .get(piece + 1)
                .copied()
                .unwrap_or(self.rows.len());
            let start = self.starts[piece];
            start + offset.min(end.saturating_sub(start + 1))
        });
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
    fn changing_tool_detail_keeps_the_message_being_read_in_view() {
        let mut transcript = Transcript::new(24);
        for path in ["a.rs", "b.rs"] {
            let heading = Line::of(path, Style::BOLD);
            transcript.push(Piece::tool(Tool::new(
                heading,
                "1\n2\n3\n4\n5",
                false,
                true,
            )));
        }

        transcript.push(written("reading"));
        transcript.push(written("later"));
        view(&mut transcript, 2);
        transcript.scroll(-1);

        for _ in 0..3 {
            transcript.cycle_detail();
            assert_eq!(view(&mut transcript, 2), ["reading", "later"]);
        }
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
