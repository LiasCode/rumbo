//! Styled text: lines of it, how wide they are, and how they are folded to
//! fit.

use std::ops::Range;
use std::sync::Arc;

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
    pub reverse: bool,
}

impl Style {
    pub const PLAIN: Self = Self {
        color: None,
        bold: false,
        dim: false,
        italic: false,
        reverse: false,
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
    /// The web address it is, or is a piece of, so the terminal opens all
    /// of it.
    pub link: Option<Arc<str>>,
}

/// A line of text in pieces, each with its look.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Line {
    pub spans: Vec<Span>,
}

impl Line {
    pub fn plain(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }

    pub fn of(text: impl Into<String>, style: Style) -> Self {
        Self::default().with(text, style)
    }

    pub fn with(mut self, text: impl Into<String>, style: Style) -> Self {
        self.push(text, style);

        self
    }

    pub fn push(&mut self, text: impl Into<String>, style: Style) {
        self.add(&text.into(), style, None);
    }

    fn add(&mut self, text: &str, style: Style, link: Option<&Arc<str>>) {
        if text.is_empty() {
            return;
        }

        match self.spans.last_mut() {
            Some(last) if last.style == style && last.link.as_ref() == link => {
                last.text.push_str(text);
            }

            _ => self.spans.push(Span {
                text: text.to_string(),
                style,
                link: link.cloned(),
            }),
        }
    }

    /// The line with the web addresses in it marked as that.
    fn linked(&self) -> Self {
        let mut linked = Self::default();

        for span in &self.spans {
            let mut rest = span.text.as_str();

            while let Some(address) = address(rest) {
                let link = Arc::from(&rest[address.clone()]);

                linked.add(&rest[..address.start], span.style, None);
                linked.add(&link, span.style, Some(&link));
                rest = &rest[address.end..];
            }

            linked.add(rest, span.style, None);
        }

        linked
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

                cut.add(piece, span.style, span.link.as_ref());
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

/// Where the first web address of a text is, without the signs that close
/// what it was written in.
fn address(text: &str) -> Option<Range<usize>> {
    let start = ["https://", "http://"]
        .iter()
        .filter_map(|scheme| text.find(scheme))
        .min()?;

    let address = text[start..]
        .split(|each: char| each.is_whitespace() || matches!(each, '<' | '>' | '"' | '`'))
        .next()?
        .trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '*', ')', ']']);

    Some(start..start + address.len())
}

/// Folds a line into lines of at most `limit` columns, at its spaces when it
/// has them. A web address that is split is still opened whole.
pub(crate) fn fold(line: &Line, limit: usize) -> Vec<Line> {
    let limit = limit.max(1);
    let line = line.linked();

    let pieces: Vec<(&str, &Span)> = line
        .spans
        .iter()
        .flat_map(|span| span.text.graphemes(true).map(move |piece| (piece, span)))
        .collect();

    let joined = |from: usize, to: usize| {
        let mut line = Line::default();

        for (piece, span) in &pieces[from..to] {
            line.add(piece, span.style, span.link.as_ref());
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

        let cut = match space {
            _ if pieces[end].0 == " " => end,
            Some(space) => space,
            None => end.max(start + 1),
        };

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
                whole.add(&span.text, span.style, span.link.as_ref());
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
    }

    #[test]
    fn a_web_address_is_opened_whole_from_each_of_its_lines() {
        let line = Line::of("see (https://a.io/long/one), or http://b.io", Style::BOLD);

        let links: Vec<(String, Option<String>)> = fold(&line, 12)
            .into_iter()
            .flat_map(|line| line.spans)
            .map(|span| (span.text, span.link.map(|link| link.to_string())))
            .collect();

        let piece = |text: &str, link: Option<&str>| (text.to_string(), link.map(str::to_string));
        let long = Some("https://a.io/long/one");

        assert_eq!(
            links,
            [
                piece("see", None),
                piece("(", None),
                piece("https://a.i", long),
                piece("o/long/one", long),
                piece("),", None),
                piece("or", None),
                piece("http://b.io", Some("http://b.io")),
            ]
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
