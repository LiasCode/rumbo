//! The little of Markdown that is worth a look of its own in a terminal:
//! headings, code, bold, and italics. The rest is shown as it is written,
//! which is how Markdown is meant to be read.

use crossterm::style::Color;

use crate::text::{Line, Style};

const CODE: Style = Style::color(Color::Cyan);

/// Reads a text a line at a time, which is how it comes.
#[derive(Debug, Default)]
pub(crate) struct Markdown {
    /// The fence the block of code it is in was opened with.
    fence: Option<String>,
}

/// A line, and how far what it folds into starts under it, so the text of
/// an item of a list stays in its column.
#[derive(Debug, PartialEq)]
pub(crate) struct Shown {
    pub line: Line,
    pub hang: usize,
}

impl Markdown {
    /// How the next line of the text is shown. A line that only opens or
    /// closes a block of code is not.
    pub fn line(&mut self, written: &str) -> Option<Shown> {
        let opened = fence(written);

        match (&self.fence, opened) {
            (Some(open), Some(mark)) if mark.starts_with(open) && written.trim() == mark => {
                self.fence = None;

                return None;
            }

            (Some(_), _) => {
                return Some(Shown {
                    line: Line::of(format!("  {written}"), CODE),
                    hang: 0,
                });
            }

            (None, Some(mark)) => {
                self.fence = Some(mark.to_string());

                return None;
            }

            (None, None) => {}
        }

        Some(self.shown(written))
    }

    /// How a line that did not end yet is shown, which changes nothing of
    /// how the next ones are.
    pub fn unfinished(&self, written: &str) -> Shown {
        if self.fence.is_some() {
            return Shown {
                line: Line::of(format!("  {written}"), CODE),
                hang: 0,
            };
        }

        self.shown(written)
    }

    fn shown(&self, written: &str) -> Shown {
        let text = written.trim_start();
        let title = text.trim_start_matches('#');
        let level = text.len() - title.len();

        if (1..=6).contains(&level) && title.starts_with(' ') {
            let mut line = inline(title.trim());

            for span in &mut line.spans {
                span.style.bold = true;
            }

            return Shown { line, hang: 0 };
        }

        Shown {
            line: inline(written.trim_end()),
            hang: marker(written),
        }
    }
}

/// The marks that open or close a block of code, when a line starts with
/// them.
fn fence(written: &str) -> Option<&str> {
    let text = written.trim_start();

    for mark in ["`", "~"] {
        let long = text.len() - text.trim_start_matches(mark).len();

        if long >= 3 {
            return Some(&text[..long]);
        }
    }

    None
}

/// How many columns the mark of an item of a list takes, with the blanks
/// before it.
fn marker(written: &str) -> usize {
    let text = written.trim_start();
    let blank = written.len() - text.len();

    if text.starts_with("- ") || text.starts_with("* ") || text.starts_with("+ ") {
        return blank + 2;
    }

    let digits = text.len()
        - text
            .trim_start_matches(|each: char| each.is_ascii_digit())
            .len();

    if digits > 0 && text[digits..].starts_with(". ") {
        return blank + digits + 2;
    }

    blank
}

/// The pieces of a line. What opens and is not closed is as it is written.
fn inline(written: &str) -> Line {
    const MARKS: [(&str, Style); 3] = [
        ("`", CODE),
        ("**", Style::BOLD),
        (
            "*",
            Style {
                italic: true,
                ..Style::PLAIN
            },
        ),
    ];

    let mut line = Line::default();
    let mut rest = written;

    'text: while let Some(at) = rest.find(['`', '*']) {
        line.push(&rest[..at], Style::PLAIN);
        rest = &rest[at..];

        for (mark, style) in MARKS {
            let Some(inside) = rest.strip_prefix(mark) else {
                continue;
            };

            // A mark beside a blank is a sign, as in 2 * 3, or a list.
            let Some(end) = inside.find(mark).filter(|end| {
                let inside = &inside[..*end];

                !inside.is_empty() && (mark == "`" || inside.trim() == inside)
            }) else {
                continue;
            };

            line.push(&inside[..end], style);
            rest = &inside[end + mark.len()..];

            continue 'text;
        }

        let signs = rest.len() - rest.trim_start_matches(['`', '*']).len();

        line.push(&rest[..signs], Style::PLAIN);
        rest = &rest[signs..];
    }

    line.push(rest, Style::PLAIN);
    line.spans.retain(|span| !span.text.is_empty());

    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_has_a_look_of_its_own_is_shown_with_it() {
        let mut markdown = Markdown::default();

        let mut line = |written: &str| markdown.line(written).map(|shown| shown.line);

        assert_eq!(
            line("## The plan of `a`"),
            Some(Line::of("The plan of ", Style::BOLD).with("a", Style { bold: true, ..CODE }))
        );

        assert_eq!(
            line("Run `a * b` **now**, 2 * 3 * 4, and **this"),
            Some(
                Line::of("Run ", Style::PLAIN)
                    .with("a * b", CODE)
                    .with(" ", Style::PLAIN)
                    .with("now", Style::BOLD)
                    .with(", 2 * 3 * 4, and **this", Style::PLAIN)
            )
        );

        assert_eq!(
            line("#hashtag snake_case"),
            Some(Line::of("#hashtag snake_case", Style::PLAIN))
        );
    }

    #[test]
    fn a_block_of_code_is_as_it_is_written() {
        let mut markdown = Markdown::default();
        let code = |text: &str| Some(Line::of(text, CODE));
        let mut line = |written: &str| markdown.line(written).map(|shown| shown.line);

        assert_eq!(line("````rust"), None);
        assert_eq!(line("# not **a** title"), code("  # not **a** title"));
        assert_eq!(line("```"), code("  ```"));
        assert_eq!(line("````"), None);
        assert_eq!(line("after"), Some(Line::of("after", Style::PLAIN)));
    }

    #[test]
    fn the_text_of_an_item_stays_in_its_column() {
        let markdown = Markdown::default();

        assert_eq!(markdown.unfinished("  - one").hang, 4);
        assert_eq!(markdown.unfinished("12. twelve").hang, 4);
        assert_eq!(markdown.unfinished("2026 was").hang, 0);
    }
}
