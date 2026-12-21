//! Language grammars identify the tokens; the terminal supplies the colors.

use std::sync::LazyLock;

use crossterm::style::Color;
use two_face::re_exports::syntect::easy::ScopeRegionIterator;
use two_face::re_exports::syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxSet};

use super::{ACCENT, CODE};
use crate::text::{Line, Style};

static LANGUAGES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_no_newlines);

static STYLES: LazyLock<Vec<(Scope, Style)>> = LazyLock::new(|| {
    [
        ("comment", Style::DIM),
        ("string", Style::color(Color::Green)),
        ("constant", Style::color(Color::Yellow)),
        ("keyword", ACCENT),
        ("storage", ACCENT),
        ("entity.name", CODE),
        ("support", CODE),
    ]
    .map(|(name, style)| (Scope::new(name).unwrap(), style))
    .into()
});

#[derive(Debug, Clone)]
pub(super) struct Syntax {
    parser: ParseState,
    scopes: ScopeStack,
}

impl Syntax {
    pub fn new(info: &str) -> Option<Self> {
        let language = info.split_whitespace().next()?;
        let syntax = LANGUAGES.find_syntax_by_token(language)?;

        Some(Self {
            parser: ParseState::new(syntax),
            scopes: ScopeStack::new(),
        })
    }

    pub fn line(&mut self, text: &str) -> Option<Line> {
        // Avoid running grammar regexes over minified files.
        if text.len() > 4096 {
            return None;
        }

        let ops = self.parser.parse_line(text, &LANGUAGES).ok()?;
        let mut line = Line::default();

        for (region, op) in ScopeRegionIterator::new(&ops, text) {
            self.scopes.apply(op).ok()?;
            if region.is_empty() {
                continue;
            }

            let style = self.scopes.as_slice().iter().rev().find_map(|scope| {
                STYLES
                    .iter()
                    .find_map(|(prefix, style)| prefix.is_prefix_of(*scope).then_some(*style))
            });

            line.push(region, style.unwrap_or(Style::PLAIN));
        }

        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_keep_their_text_and_their_context_across_lines() {
        let mut rust = Syntax::new("rust ignore").unwrap();
        let line = rust.line("let x = 42; /* note").unwrap();
        assert_eq!(line.spans[0].style, ACCENT);
        assert!(
            line.spans
                .iter()
                .any(|span| span.text == "42" && span.style.color == Some(Color::Yellow))
        );
        assert_eq!(
            rust.line("still a comment").unwrap(),
            Line::of("still a comment", Style::DIM)
        );

        for language in ["typescript", "python", "json", "bash"] {
            let mut syntax = Syntax::new(language).unwrap();
            let line = syntax.line("\"hello\"").unwrap();
            assert_eq!(
                line,
                Line::of("\"hello\"", Style::color(Color::Green)),
                "{language}"
            );
        }
    }
}
