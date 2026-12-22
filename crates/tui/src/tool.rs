//! A completed tool keeps its output so changing the view never runs it again.

use crossterm::style::Color;

use crate::text::{Line, Style, clean, hung};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Detail {
    #[default]
    Normal,
    Expanded,
    Compact,
}

impl Detail {
    pub fn next(self) -> Self {
        match self {
            Self::Normal => Self::Expanded,
            Self::Expanded => Self::Compact,
            Self::Compact => Self::Normal,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Expanded => "expanded",
            Self::Compact => "compact",
        }
    }
}

/// A preview of the replacement requested, not a diff of the working tree.
#[derive(Debug)]
pub(crate) struct Replacement {
    old: String,
    new: String,
}

impl Replacement {
    pub fn from_args(args: &serde_json::Value) -> Option<Self> {
        let old = args.get("old")?.as_str()?;
        let new = args.get("new")?.as_str()?;
        if old == new || old.is_empty() {
            return None;
        }
        Some(Self {
            old: clean(old),
            new: clean(new),
        })
    }

    fn preview(&self) -> String {
        let old: Vec<_> = self.old.split_inclusive('\n').collect();
        let new: Vec<_> = self.new.split_inclusive('\n').collect();
        let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
        let end = old[start..]
            .iter()
            .rev()
            .zip(new[start..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let mut preview = String::new();
        for (marker, lines) in [("- ", old), ("+ ", new)] {
            for line in &lines[start..lines.len() - end] {
                preview.push_str(marker);
                preview.push_str(line.trim_end_matches('\n'));
                preview.push('\n');
            }
        }
        preview
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Tool {
    heading: Line,
    output: String,
    failed: bool,
    read: bool,
    preview_lines: usize,
    pub detail: Option<Detail>,
}

impl Tool {
    pub fn new(heading: Line, result: &str, failed: bool, read: bool) -> Self {
        Self {
            heading,
            output: clean(result),
            failed,
            read,
            preview_lines: 0,
            detail: None,
        }
    }

    pub fn show_replacement(&mut self, edit: Replacement) {
        let preview = edit.preview();
        self.preview_lines = preview.lines().count();
        self.output.insert_str(0, &preview);
    }

    fn mode(&self, detail: Detail) -> Detail {
        self.detail.unwrap_or(if self.failed {
            Detail::Expanded
        } else {
            detail
        })
    }

    pub fn review(&self) -> (&Line, &str, bool) {
        (&self.heading, self.output.trim_matches('\n'), self.failed)
    }

    pub fn toggle(&mut self, detail: Detail) {
        self.detail = Some(match self.mode(detail) {
            Detail::Expanded => Detail::Compact,
            _ => Detail::Expanded,
        });
    }

    pub fn compact_read(&self, detail: Detail) -> bool {
        self.read
            && !self.failed
            && detail == Detail::Compact
            && self.mode(detail) == Detail::Compact
    }

    pub fn output_row(&self, line: usize, width: usize) -> usize {
        let indent = if width > 5 { 5 } else { 0 };
        let preceding = self
            .output
            .trim_matches('\n')
            .lines()
            .take(line.saturating_sub(1));
        1 + preceding
            .map(|text| {
                crate::text::fold(&Line::of(text.trim_end(), Style::PLAIN), width - indent).len()
            })
            .sum::<usize>()
    }

    pub fn rows(&self, width: usize, detail: Detail) -> Vec<Line> {
        let mode = self.mode(detail);
        let mut rows = vec![self.heading.clone().cut(width)];
        if mode == Detail::Compact {
            return rows;
        }

        let output = self.output.trim_matches('\n');
        let output = if output.trim().is_empty() {
            "(nothing)"
        } else {
            output
        };
        let mut lines = output.lines().enumerate();
        let style = if self.failed {
            Style::PLAIN
        } else {
            Style::DIM
        };

        for (index, line) in lines.by_ref() {
            if mode == Detail::Normal && index == 4 {
                let more = lines.count() + 1;
                let unit = if more == 1 { "line" } else { "lines" };
                rows.push(Line::of(
                    format!("     … {more} more {unit} · ctrl+o"),
                    Style::DIM,
                ));
                break;
            }

            let style = if index < self.preview_lines {
                Style::color(if line.starts_with('+') {
                    Color::Green
                } else {
                    Color::Red
                })
            } else {
                style
            };
            let prefix = if width <= 5 {
                ""
            } else if index == 0 {
                "  ⎿  "
            } else {
                "     "
            };
            let first = Line::of(prefix, Style::DIM);
            let text = line.trim_end();

            if mode == Detail::Expanded {
                rows.extend(hung(&first, &Line::of(text, style), 0, width));
            } else {
                rows.push(first.with(text, style).cut(width));
            }
        }

        rows
    }
}

pub(crate) fn reads(count: usize) -> Line {
    Line::of("✓ ", Style::color(Color::Green)).with(format!("{count} reads"), Style::DIM)
}
