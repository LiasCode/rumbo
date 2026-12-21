//! Markdown that can be shown one line at a time as the answer arrives.

mod syntax;
mod table;

use std::sync::Arc;

use crossterm::style::Color;

use syntax::Syntax;
pub(crate) use table::Table;

use crate::text::{Line, Style};

const ACCENT: Style = Style::color(Color::Magenta);
const CODE: Style = Style::color(Color::Cyan);

/// Reads a text a line at a time, which is how it comes.
#[derive(Debug, Clone, Default)]
pub(crate) struct Markdown {
    /// The fence the block of code it is in was opened with.
    fence: Option<String>,
    syntax: Option<Box<Syntax>>,
    pending: Option<Pending>,
}

/// A line with pipes is ordinary text until a divider confirms the table.
#[derive(Debug, Clone)]
enum Pending {
    Header(String),
    Table(Arc<Table>),
}

pub(crate) enum Block {
    Text(Shown),
    Table(Arc<Table>),
}

/// The prefix stays outside the text so folded rows align with its start.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Shown {
    pub prefix: Line,
    pub line: Line,
}

impl Markdown {
    pub fn push(&mut self, text: &str) -> Vec<Block> {
        let mut blocks = Vec::new();
        match &mut self.pending {
            Some(Pending::Header(header)) => {
                if let Some(table) = Table::new(header, text) {
                    self.pending = Some(Pending::Table(Arc::new(table)));
                    return blocks;
                }
            }
            Some(Pending::Table(table)) => {
                if Arc::make_mut(table).push(text) {
                    return blocks;
                }
            }
            None => {}
        }

        blocks.extend(self.finish());
        if self.fence.is_none() && text.contains('|') && fence(text).is_none() {
            self.pending = Some(Pending::Header(text.to_owned()));
        } else if !text.trim().is_empty()
            && let Some(shown) = self.line(text)
        {
            blocks.push(Block::Text(shown));
        }

        blocks
    }

    pub fn finish(&mut self) -> Option<Block> {
        match self.pending.take()? {
            Pending::Header(header) => Some(Block::Text(self.shown(&header))),
            Pending::Table(table) => Some(Block::Table(table)),
        }
    }

    /// How the next line of the text is shown. A line that only opens or
    /// closes a block of code is not.
    fn line(&mut self, written: &str) -> Option<Shown> {
        let opened = fence(written);

        match (&self.fence, opened) {
            (Some(open), Some(mark)) if mark.starts_with(open) && written.trim() == mark => {
                self.fence = None;
                self.syntax = None;

                return None;
            }

            (None, Some(mark)) => {
                self.fence = Some(mark.to_string());
                self.syntax = Syntax::new(&written.trim_start()[mark.len()..]).map(Box::new);

                return None;
            }

            _ => {}
        }

        if self.fence.is_some() {
            let line = self.syntax.as_mut().and_then(|syntax| syntax.line(written));
            return Some(Shown {
                prefix: Line::of("│ ", Style::DIM),
                line: line.unwrap_or_else(|| Line::of(written, CODE)),
            });
        }

        Some(self.shown(written))
    }

    fn shown(&self, written: &str) -> Shown {
        let text = written.trim_start();
        let title = text.trim_start_matches('#');
        let level = text.len() - title.len();

        if (1..=6).contains(&level) && title.starts_with(' ') {
            let mut line = inline(title.trim());

            for span in &mut line.spans {
                span.style.bold = true;
                if level <= 2 && span.style.color.is_none() {
                    span.style.color = ACCENT.color;
                }
            }

            return Shown {
                line,
                ..Shown::default()
            };
        }

        let mut prefix = Line::of(&written[..written.len() - text.len()], Style::PLAIN);
        let text = if let Some(quote) = text.strip_prefix("> ") {
            prefix.push("▎ ", ACCENT);
            quote
        } else {
            text
        };

        let body = item(text, &mut prefix);

        Shown {
            prefix,
            line: inline(body.trim_end()),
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

/// Keep the number of an ordered item, but use one bullet for all lists.
fn item<'a>(text: &'a str, prefix: &mut Line) -> &'a str {
    if let Some(body) = text
        .strip_prefix(['-', '*', '+'])
        .and_then(|rest| rest.strip_prefix(' '))
    {
        if let Some(task) = body
            .strip_prefix("[x] ")
            .or_else(|| body.strip_prefix("[X] "))
        {
            prefix.push("✓ ", Style::color(Color::Green));
            return task;
        }

        if let Some(task) = body.strip_prefix("[ ] ") {
            prefix.push("□ ", ACCENT);
            return task;
        }

        prefix.push("• ", ACCENT);
        return body;
    }

    let rest = text.trim_start_matches(|each: char| each.is_ascii_digit());
    if rest.len() < text.len() && (rest.starts_with(". ") || rest.starts_with(") ")) {
        prefix.push(&text[..text.len() - rest.len() + 2], ACCENT);
        return &rest[2..];
    }

    text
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
            Some(
                Line::of(
                    "The plan of ",
                    Style {
                        bold: true,
                        ..ACCENT
                    }
                )
                .with("a", Style { bold: true, ..CODE })
            )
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

        assert_eq!(line("````unknown-language"), None);
        assert_eq!(line("# not **a** title"), code("# not **a** title"));
        assert_eq!(line("```"), code("```"));
        assert_eq!(line("````"), None);
        assert_eq!(line("after"), Some(Line::of("after", Style::PLAIN)));
    }

    #[test]
    fn the_text_of_an_item_stays_in_its_column() {
        let markdown = Markdown::default();

        assert_eq!(markdown.shown("  - one").prefix.width(), 4);
        assert_eq!(markdown.shown("12. twelve").prefix.width(), 4);
        assert_eq!(markdown.shown("2026 was").prefix.width(), 0);
        assert_eq!(
            markdown.shown("> * [ ] **test**"),
            Shown {
                prefix: Line::of("▎ □ ", ACCENT),
                line: Line::of("test", Style::BOLD),
            }
        );
    }
}
