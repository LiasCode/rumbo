//! Styled text: lines of it, how wide they are, and how they are folded to
//! fit.

use crossterm::style::Color;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// How a piece of text looks. The colors are the terminal's own, so they go
/// with the theme the person has there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Style {
    pub color: Option<Color>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
}

impl Style {
    pub const PLAIN: Self = Self {
        color: None,
        bold: false,
        dim: false,
        italic: false,
    };

    pub const DIM: Self = Self {
        dim: true,
        ..Self::PLAIN
    };

    pub const BOLD: Self = Self {
        bold: true,
        ..Self::PLAIN
    };

    pub const fn color(color: Color) -> Self {
        Self {
            color: Some(color),
            ..Self::PLAIN
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Span {
    pub text: String,
    pub style: Style,
}

/// A line of text in pieces, each with its look.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Line {
    pub spans: Vec<Span>,
}

impl Line {
    pub fn of(text: impl Into<String>, style: Style) -> Self {
        Self::default().with(text, style)
    }

    pub fn with(mut self, text: impl Into<String>, style: Style) -> Self {
        self.push(text, style);

        self
    }

    pub fn push(&mut self, text: impl Into<String>, style: Style) {
        let text = text.into();

        match self.spans.last_mut() {
            Some(last) if last.style == style => last.text.push_str(&text),
            _ => self.spans.push(Span { text, style }),
        }
    }

    pub fn width(&self) -> usize {
        self.spans.iter().map(|span| width(&span.text)).sum()
    }

    /// The line cut to `limit` columns, saying so with an ellipsis.
    pub fn cut(self, limit: usize) -> Self {
        if self.width() <= limit {
            return self;
        }

        let mut cut = Self::default();
        let mut left = limit.saturating_sub(1);

        'line: for span in &self.spans {
            for piece in span.text.graphemes(true) {
                let wide = width(piece);

                if wide > left {
                    break 'line;
                }

                cut.push(piece, span.style);
                left -= wide;
            }
        }

        cut.push("…", Style::DIM);

        cut
    }
}

/// How many columns a text takes.
pub(crate) fn width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// Folds a line into lines of at most `limit` columns, at its spaces when it
/// has them. A web address is never split, so it can still be opened from
/// the terminal: one that does not fit makes a line that is too long.
pub(crate) fn fold(line: &Line, limit: usize) -> Vec<Line> {
    let limit = limit.max(1);

    let pieces: Vec<(&str, Style)> = line
        .spans
        .iter()
        .flat_map(|span| span.text.graphemes(true).map(|piece| (piece, span.style)))
        .collect();

    let joined = |from: usize, to: usize| {
        let mut line = Line::default();

        for (piece, style) in &pieces[from..to] {
            line.push(*piece, *style);
        }

        line
    };

    let mut folded = Vec::new();
    let mut start = 0;

    while start < pieces.len() {
        let mut end = start;
        let mut used = 0;
        let mut words = false;
        let mut space = None;

        while end < pieces.len() && used + width(pieces[end].0) <= limit {
            if pieces[end].0 != " " {
                words = true;
            } else if words {
                space = Some(end);
            }

            used += width(pieces[end].0);
            end += 1;
        }

        if end == pieces.len() {
            folded.push(joined(start, end));

            return folded;
        }

        let mut cut = match space {
            _ if pieces[end].0 == " " => end,
            Some(space) => space,
            None => end.max(start + 1),
        };

        if space.is_none() && cut < pieces.len() && pieces[cut].0 != " " {
            let rest = pieces[start..].iter().position(|(piece, _)| *piece == " ");
            let word = start + rest.unwrap_or(pieces.len() - start);
            let text: String = pieces[start..word]
                .iter()
                .map(|(piece, _)| *piece)
                .collect();

            if text.contains("://") {
                cut = word;
            }
        }

        folded.push(joined(start, cut));
        start = cut;

        while start < pieces.len() && pieces[start].0 == " " {
            start += 1;
        }
    }

    if folded.is_empty() {
        folded.push(Line::default());
    }

    folded
}

/// Folds a line that starts with `first`, and whose other lines start with
/// as many columns left blank, plus `hang`.
pub(crate) fn hung(first: &Line, line: &Line, hang: usize, limit: usize) -> Vec<Line> {
    let start = first.width();
    let blank = " ".repeat(start + hang);

    fold(line, limit.saturating_sub(start + hang))
        .into_iter()
        .enumerate()
        .map(|(index, folded)| {
            let mut whole = match index {
                0 => first.clone(),
                _ => Line::of(blank.clone(), Style::PLAIN),
            };

            for span in folded.spans {
                whole.push(span.text, span.style);
            }

            whole
        })
        .collect()
}

/// A text without what a terminal would take as an order: what a program
/// or a model writes is shown, and never moves the cursor or changes a
/// color. Its tabs are spaces, so its width can be known.
pub(crate) fn clean(text: &str) -> String {
    let mut clean = String::with_capacity(text.len());
    let mut rest = text.chars().peekable();

    while let Some(each) = rest.next() {
        match each {
            '\n' => clean.push('\n'),
            '\t' => clean.push_str("    "),

            '\u{1b}' => match rest.next() {
                // What sets a color or moves the cursor ends with a letter
                // or a sign, and what sets a title, with a bell or an escape.
                Some('[') => {
                    while rest
                        .next_if(|each| !('\u{40}'..='\u{7e}').contains(each))
                        .is_some()
                    {}

                    rest.next();
                }

                Some(']') => {
                    while let Some(each) = rest.next() {
                        if each == '\u{7}' {
                            break;
                        }

                        if each == '\u{1b}' {
                            rest.next_if_eq(&'\\');

                            break;
                        }
                    }
                }

                _ => {}
            },

            each if each.is_control() => {}
            each => clean.push(each),
        }
    }

    clean
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folded(text: &str, limit: usize) -> Vec<String> {
        fold(&Line::of(text, Style::PLAIN), limit)
            .iter()
            .map(|line| line.spans.iter().map(|span| span.text.as_str()).collect())
            .collect()
    }

    #[test]
    fn a_line_is_folded_at_its_spaces_and_keeps_its_indent() {
        assert_eq!(folded("", 5), [""]);
        assert_eq!(folded("one two three", 7), ["one two", "three"]);
        assert_eq!(folded("one two", 5), ["one", "two"]);
        assert_eq!(folded("    let x = 1;", 10), ["    let x", "= 1;"]);
        assert_eq!(folded("abcdefgh", 3), ["abc", "def", "gh"]);

        // A wide character takes two columns, and is never split.
        assert_eq!(folded("日本語", 5), ["日本", "語"]);
        assert_eq!(folded("日", 1), ["日"]);

        assert_eq!(
            folded("see https://example.com/a/long/one now", 10),
            ["see", "https://example.com/a/long/one", "now"]
        );
    }

    #[test]
    fn what_a_terminal_would_obey_is_taken_out() {
        assert_eq!(
            clean("\u{1b}[31mred\u{1b}[0m\tend\r\n\u{1b}]0;title\u{7}a\u{1b}]8;;x\u{1b}\\b\u{8}"),
            "red    end\nab"
        );
        assert_eq!(clean("\u{1b}[?25l\u{1b}"), "");
    }

    #[test]
    fn a_line_that_is_too_long_is_cut() {
        let line = Line::of("one ", Style::BOLD).with("two", Style::PLAIN);

        assert_eq!(line.clone().cut(7), line);
        assert_eq!(
            line.cut(6),
            Line::of("one ", Style::BOLD)
                .with("t", Style::PLAIN)
                .with("…", Style::DIM)
        );
    }
}
