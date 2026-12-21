//! A table stays in cells until the transcript knows the terminal width.

use std::fmt::Alignment;

use super::inline;
use crate::text::{Line, Style, fold};

#[derive(Debug, Clone)]
pub(crate) struct Table {
    align: Vec<Alignment>,
    rows: Vec<Vec<Line>>,
}

fn cells(text: &str) -> Option<Vec<String>> {
    let mut chars = text.trim().chars().peekable();
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut code = false;

    chars.next_if_eq(&'|');
    while let Some(ch) = chars.next() {
        match ch {
            '\\' if chars.next_if_eq(&'|').is_some() => cell.push('|'),
            '`' => {
                code = !code;
                cell.push(ch);
            }
            '|' if !code => cells.push(std::mem::take(&mut cell)),
            _ => cell.push(ch),
        }
    }

    if !cell.is_empty() {
        cells.push(cell);
    }

    (!cells.is_empty()).then_some(cells)
}

fn alignment(cell: &str) -> Option<Alignment> {
    let mark = cell.trim();
    let left = mark.starts_with(':');
    let right = mark.ends_with(':');
    let dashes = mark.strip_prefix(':').unwrap_or(mark);
    let dashes = dashes.strip_suffix(':').unwrap_or(dashes);

    if dashes.is_empty() || !dashes.bytes().all(|ch| ch == b'-') {
        return None;
    }

    Some(match (left, right) {
        (true, true) => Alignment::Center,
        (_, true) => Alignment::Right,
        _ => Alignment::Left,
    })
}

impl Table {
    pub fn new(header: &str, divider: &str) -> Option<Self> {
        if !divider.contains('|') {
            return None;
        }

        let align = cells(divider)?
            .iter()
            .map(|cell| alignment(cell))
            .collect::<Option<Vec<_>>>()?;
        let mut table = Self {
            align,
            rows: Vec::new(),
        };
        if !table.push(header) {
            return None;
        }

        for cell in &mut table.rows[0] {
            for span in &mut cell.spans {
                span.style.bold = true;
            }
        }

        Some(table)
    }

    pub fn push(&mut self, text: &str) -> bool {
        if !text.contains('|') {
            return false;
        }

        let Some(cells) = cells(text).filter(|cells| cells.len() == self.align.len()) else {
            return false;
        };

        self.rows
            .push(cells.iter().map(|cell| inline(cell.trim())).collect());
        true
    }

    pub fn render(&self, first: &Line, width: usize) -> Vec<Line> {
        let indent = Line::of(" ".repeat(first.width()), Style::PLAIN);
        let available = width.saturating_sub(first.width());
        let columns = self.align.len();
        let space = available.saturating_sub((columns - 1) * 3);
        let mut lines = Vec::new();

        // Stack cells when even two columns of text per cell would not fit.
        if space < 2 * columns {
            for row in &self.rows {
                for cell in row {
                    lines.extend(fold(cell, available));
                }
                lines.push(Line::of("─".repeat(available), Style::DIM));
            }
        } else {
            let widths = self.widths(space);
            for (index, row) in self.rows.iter().enumerate() {
                self.render_row(row, &widths, &mut lines);

                if index == 0 {
                    let rules: Vec<_> = widths.iter().map(|width| "─".repeat(*width)).collect();
                    lines.push(Line::of(rules.join("─┼─"), Style::DIM));
                }
            }
        }

        for (index, line) in lines.iter_mut().enumerate() {
            let prefix = if index == 0 { first } else { &indent };
            line.spans.splice(..0, prefix.spans.iter().cloned());
        }

        lines
    }

    fn render_row(&self, row: &[Line], widths: &[usize], lines: &mut Vec<Line>) {
        let mut cells: Vec<_> = row
            .iter()
            .zip(widths)
            .map(|(cell, width)| fold(cell, *width).into_iter())
            .collect();
        while cells.iter().any(|cell| cell.len() > 0) {
            let mut line = Line::default();
            for (i, cell) in cells.iter_mut().enumerate() {
                if i > 0 {
                    line.push(" │ ", Style::DIM);
                }

                let part = cell.next().unwrap_or_default();
                let padding = widths[i].saturating_sub(part.width());
                let left = match self.align[i] {
                    Alignment::Left => 0,
                    Alignment::Center => padding / 2,
                    Alignment::Right => padding,
                };

                line.push(" ".repeat(left), Style::PLAIN);
                line.spans.extend(part.spans);
                if i + 1 < widths.len() {
                    line.push(" ".repeat(padding - left), Style::PLAIN);
                }
            }
            lines.push(line);
        }
    }

    // Give narrow columns their natural width before sharing the rest.
    fn widths(&self, mut space: usize) -> Vec<usize> {
        let mut widths = vec![2; self.align.len()];
        for row in &self.rows {
            for (width, cell) in widths.iter_mut().zip(row) {
                *width = (*width).max(cell.width());
            }
        }

        let mut order: Vec<_> = (0..widths.len()).collect();
        order.sort_unstable_by_key(|i| widths[*i]);
        for (n, i) in order.into_iter().enumerate() {
            widths[i] = widths[i].min(space / (widths.len() - n));
            space -= widths[i];
        }

        widths
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipes_and_wide_characters_stay_in_their_cells() {
        let mut table = Table::new("| Key | Value |", "| --- | :---: |").unwrap();
        assert!(table.push(r"| `a|b` | 日\| |"));
        assert!(!table.push("one | two | three"));
        let lines = table.render(&Line::default(), 30);
        assert!(lines[0].spans[0].style.bold);
        assert_eq!(
            lines[2].spans[0],
            Line::of("a|b", super::super::CODE).spans[0]
        );
        let text: String = lines[2]
            .spans
            .iter()
            .map(|span| span.text.as_str())
            .collect();
        assert_eq!(text, "a|b │  日|");

        let narrow = table.render(&Line::default(), 5);
        assert!(narrow.iter().all(|line| line.width() <= 5));
        assert_eq!(narrow[4], Line::of("日|", Style::PLAIN));
    }

    #[test]
    fn a_table_needs_a_matching_divider() {
        assert!(Table::new("a | b", "---").is_none());
        assert!(Table::new("a | b", "--- | --- | ---").is_none());
        assert!(Table::new("a | b", "c | d").is_none());
    }
}
