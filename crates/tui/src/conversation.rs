//! The conversation as lines of the terminal: what the person said, what
//! the model answers as it comes, and the tools it calls.

use crossterm::style::Color;
use rumbo_client::subject;
use serde_json::Value;

use crate::markdown::{Markdown, Shown};
use crate::text::{Line, Style, clean, hung};

/// How much of what a tool returned is shown. The model has all of it, and
/// so does the session.
const RESULT_LINES: usize = 4;

const PERSON: Style = Style {
    bold: true,
    ..Style::color(Color::Cyan)
};

const BULLET: &str = "● ";
const UNDER: &str = "  ";
const RESULT: &str = "  ⎿  ";

/// What was written last, which says whether what follows is set apart from
/// it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Last {
    #[default]
    Nothing,
    Notice,
    Block,
}

/// A tool that was called and did not return yet.
#[derive(Debug)]
struct Call {
    name: String,
    /// What it was called on.
    subject: String,
    /// What it says it is doing.
    progress: String,
}

#[derive(Debug, Default)]
pub(crate) struct Conversation {
    /// The columns a line can take.
    pub width: usize,
    done: Vec<Line>,
    last: Last,
    markdown: Markdown,
    /// What the model wrote of the line it is writing.
    partial: String,
    /// Whether a text of the model is being written.
    speaking: bool,
    /// The blank lines it wrote, which are shown once something follows.
    blank: usize,
    calls: Vec<Call>,
}

impl Conversation {
    pub fn new(width: usize) -> Self {
        Self {
            width,
            ..Self::default()
        }
    }

    /// What is finished since the last time, to be written once.
    pub fn done(&mut self) -> Vec<Line> {
        std::mem::take(&mut self.done)
    }

    /// What the conversation is, which everything else is set apart from.
    pub fn title(&mut self, text: &str) {
        self.told(text, Style::DIM);
        self.last = Last::Block;
    }

    /// What the person said, with the files they gave.
    pub fn said(&mut self, text: &str, files: &[String]) {
        self.apart();

        let text = clean(text);
        let mut first = Line::of("> ", PERSON);

        for line in text.lines().chain(files.iter().map(String::as_str)) {
            let line = Line::of(line, Style::BOLD);

            self.done.extend(hung(&first, &line, 0, self.width));
            first = Line::of(UNDER, Style::PLAIN);
        }
    }

    /// A piece of what the model says.
    pub fn text(&mut self, piece: &str) {
        self.partial.push_str(piece);

        while let Some(end) = self.partial.find('\n') {
            let line: String = self.partial.drain(..=end).collect();

            self.line(&clean(line.trim_end_matches('\n')));
        }
    }

    /// A line of the model's that is whole.
    fn line(&mut self, line: &str) {
        if line.trim().is_empty() {
            self.blank += usize::from(self.speaking);

            return;
        }

        let Some(shown) = self.markdown.line(line) else {
            return;
        };

        let lines = self.spoken(shown);

        if !self.speaking {
            self.last = Last::Block;
            self.speaking = true;
        }

        self.blank = 0;
        self.done.extend(lines);
    }

    /// A line of the model's as it goes after what there is.
    fn spoken(&self, shown: Shown) -> Vec<Line> {
        let (apart, first) = match self.speaking {
            true => (self.blank, Line::of(UNDER, Style::PLAIN)),
            false => (
                usize::from(self.last != Last::Nothing),
                Line::of(BULLET, Style::PLAIN),
            ),
        };

        let mut lines = vec![Line::default(); apart];

        lines.extend(hung(&first, &shown.line, shown.hang, self.width));

        lines
    }

    /// Ends the text the model was writing.
    pub fn end_text(&mut self) {
        let partial = std::mem::take(&mut self.partial);

        self.line(&clean(&partial));
        self.markdown = Markdown::default();
        self.speaking = false;
        self.blank = 0;
    }

    pub fn tool_started(&mut self, name: &str, args: Option<&Value>) {
        self.end_text();

        // A tool that is not known for what it is called on is shown with
        // all it was given.
        let given = || {
            args.filter(|args| args.as_object().is_some_and(|args| !args.is_empty()))
                .map(Value::to_string)
        };

        self.calls.push(Call {
            name: clean(name),
            subject: clean(&subject(args).or_else(given).unwrap_or_default()),
            progress: String::new(),
        });
    }

    pub fn tool_progress(&mut self, name: &str, text: &str) {
        if let Some(call) = self.calls.iter_mut().find(|call| call.name == name) {
            call.progress = clean(text)
                .lines()
                .next_back()
                .unwrap_or_default()
                .to_string();
        }
    }

    pub fn tool_finished(&mut self, name: &str, result: &str, failed: bool) {
        self.end_text();

        let called = self.calls.iter().position(|call| call.name == name);

        let call = match called {
            Some(index) => self.calls.remove(index),

            None => Call {
                name: clean(name),
                subject: String::new(),
                progress: String::new(),
            },
        };

        let color = if failed { Color::Red } else { Color::Green };

        self.apart();
        self.done
            .push(called_line(&call, Style::color(color)).cut(self.width));

        let result = clean(result);
        let lines: Vec<&str> = result.trim_matches('\n').lines().collect();

        if lines.iter().all(|line| line.trim().is_empty()) {
            self.under("(nothing)", true);

            return;
        }

        for (index, line) in lines.iter().take(RESULT_LINES).enumerate() {
            self.under(line.trim_end(), index == 0);
        }

        match lines.len().saturating_sub(RESULT_LINES) {
            0 => {}
            1 => self.under("… 1 more line", false),
            more => self.under(&format!("… {more} more lines"), false),
        }
    }

    /// A line of what a tool returned, under its call.
    fn under(&mut self, text: &str, first: bool) {
        let start = match first {
            true => RESULT.to_string(),
            false => " ".repeat(RESULT.chars().count()),
        };

        self.done
            .push(Line::of(format!("{start}{text}"), Style::DIM).cut(self.width));
    }

    /// Says that the tools that did not return will not.
    pub fn stop_calls(&mut self) {
        for call in std::mem::take(&mut self.calls) {
            self.apart();
            self.done
                .push(called_line(&call, Style::DIM).cut(self.width));
            self.under("did not return", true);
        }
    }

    /// Something to know that nobody said.
    pub fn notice(&mut self, text: &str) {
        self.told(text, Style::DIM);
    }

    /// Something that went wrong.
    pub fn error(&mut self, text: &str) {
        self.told(text, Style::color(Color::Red));
    }

    /// What was asked of rumbo, the provider, or an extension, as it says
    /// it.
    pub fn answer(&mut self, text: &str) {
        self.told(text, Style::PLAIN);
    }

    /// Lines that go on from the ones before when those are of the same
    /// kind, so what one thing says in several pieces reads as one.
    fn told(&mut self, text: &str, style: Style) {
        self.end_text();

        if self.last == Last::Block {
            self.done.push(Line::default());
        }

        self.last = Last::Notice;

        let text = clean(text);

        for line in text.trim_matches('\n').lines() {
            let blank = line.len() - line.trim_start().len();
            let first = Line::of(UNDER, style);

            self.done
                .extend(hung(&first, &Line::of(line, style), blank, self.width));
        }
    }

    /// Sets what follows apart from what there is.
    fn apart(&mut self) {
        self.end_text();

        if self.last != Last::Nothing {
            self.done.push(Line::default());
        }

        self.last = Last::Block;
    }

    /// What is not finished: the line the model is writing, and the tools
    /// it waits for. `limit` is how many lines of the first are shown, the
    /// last ones.
    pub fn live(&self, limit: usize) -> Vec<Line> {
        let mut lines = Vec::new();
        let partial = clean(&self.partial);

        if !partial.trim().is_empty() {
            lines = self.spoken(self.markdown.unfinished(&partial));

            let over = lines.len().saturating_sub(limit);

            lines.drain(..over);
        }

        for call in &self.calls {
            lines.push(Line::default());
            lines.push(called_line(call, Style::DIM).cut(self.width));

            if !call.progress.is_empty() {
                lines.push(Line::of(format!("{RESULT}{}", call.progress), Style::DIM));
            }
        }

        lines
    }
}

fn called_line(call: &Call, bullet: Style) -> Line {
    let line = Line::of(BULLET, bullet).with(&call.name, Style::BOLD);

    if call.subject.is_empty() {
        return line;
    }

    line.with(format!(" {}", call.subject), Style::PLAIN)
}
