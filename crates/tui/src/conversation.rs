//! The conversation as lines of the terminal: what the person said, what
//! the model answers as it comes, and the tools it calls.

use std::time::Instant;

use crossterm::style::Color;
use rumbo_client::subject;
use serde_json::Value;

use crate::markdown::{Block, Markdown};
use crate::review::{Mark, Review};
use crate::text::{Line, Style, clean};
use crate::tool::{Replacement, Tool};
use crate::transcript::{Piece, Transcript};

const PERSON: Style = Style {
    bold: true,
    ..Style::color(Color::Cyan)
};

const BULLET: &str = "● ";
const THOUGHT: &str = "○ ";
const UNDER: &str = "  ";
const RESULT: &str = "  ⎿  ";

/// What was written last, which says whether what follows is set apart from
/// it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Last {
    #[default]
    Nothing,
    Intro,
    Notice,
    Tool,
    Block,
}

/// What the model writes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Voice {
    #[default]
    Answer,
    /// What it thinks on the way to that, which is shown dimmed.
    Thought,
}

/// A tool that was called and did not return yet.
#[derive(Debug)]
struct Call {
    name: String,
    /// What it was called on.
    subject: String,
    /// What it says it is doing.
    progress: String,
    since: Option<Instant>,
    replacement: Option<Replacement>,
}

#[derive(Debug, Default)]
pub(crate) struct Conversation {
    /// What is finished.
    pub written: Transcript,
    last: Last,
    markdown: Markdown,
    /// What the model wrote of the line it is writing.
    partial: String,
    voice: Voice,
    /// Whether a text of the model is being written.
    speaking: bool,
    /// The blank lines it wrote, which are shown once something follows.
    blank: usize,
    calls: Vec<Call>,
}

impl Conversation {
    pub fn new(width: usize) -> Self {
        Self {
            written: Transcript::new(width),
            ..Self::default()
        }
    }

    /// The part in view when there is room for `height` rows.
    pub fn view(&mut self, height: usize) -> Vec<Line> {
        let unfinished: Vec<_> = self
            .unfinished()
            .iter()
            .flat_map(|piece| piece.rows(self.written.width(), self.written.detail))
            .collect();

        self.written.view(&unfinished, height)
    }

    pub fn review(&self, searching: bool) -> Review {
        self.written.review(&self.unfinished(), searching)
    }

    /// What the conversation is, which everything else is set apart from.
    pub fn title(&mut self, text: &str) {
        self.told(text, Style::DIM);
        self.last = Last::Intro;
    }

    pub fn is_intro(&self) -> bool {
        self.last == Last::Intro && self.partial.is_empty() && self.calls.is_empty()
    }

    /// What the person said, with the files they gave.
    pub fn said(&mut self, text: &str, files: &[String]) {
        self.apart();

        let text = clean(text);
        let mut mark = Mark::User;

        for line in text.lines().chain(files.iter().map(String::as_str)) {
            let line = Line::of(line, Style::BOLD);

            self.written
                .push(Piece::folded(Line::of("▌ ", PERSON), line, 0).marked(mark));
            mark = Mark::None;
        }
    }

    /// A piece of what the model says.
    pub fn text(&mut self, piece: &str) {
        self.write(Voice::Answer, piece);
    }

    /// A piece of what the model thinks.
    pub fn thought(&mut self, piece: &str) {
        self.write(Voice::Thought, piece);
    }

    fn write(&mut self, voice: Voice, piece: &str) {
        if voice != self.voice {
            self.end_text();
            self.voice = voice;
        }

        self.partial.push_str(piece);

        while let Some(end) = self.partial.find('\n') {
            let line: String = self.partial.drain(..=end).collect();

            self.line(&clean(line.trim_end_matches('\n')));
        }
    }

    /// A line of the model's that is whole.
    fn line(&mut self, line: &str) {
        let blocks = self.markdown.push(line);
        self.write_blocks(blocks);

        if line.trim().is_empty() {
            self.blank += usize::from(self.speaking);
        }
    }

    fn write_blocks(&mut self, blocks: impl IntoIterator<Item = Block>) {
        let pieces = self.spoken(blocks);
        if pieces.is_empty() {
            return;
        }

        self.last = Last::Block;
        self.speaking = true;
        self.blank = 0;

        for piece in pieces {
            self.written.push(piece);
        }
    }

    fn spoken(&self, blocks: impl IntoIterator<Item = Block>) -> Vec<Piece> {
        let mut pieces = Vec::new();
        for block in blocks {
            let start = !self.speaking && pieces.is_empty();
            if pieces.is_empty() {
                let apart = if start {
                    usize::from(self.last != Last::Nothing)
                } else {
                    self.blank
                };
                pieces.resize(apart, Piece::default());
            }

            let bullet = match self.voice {
                Voice::Answer => BULLET,
                Voice::Thought => THOUGHT,
            };

            let mut first = Line::of(if start { bullet } else { UNDER }, Style::PLAIN);
            pieces.push(match block {
                Block::Text(shown) => {
                    let mut line = shown.line;

                    first.spans.extend(shown.prefix.spans);

                    if self.voice == Voice::Thought {
                        for span in first.spans.iter_mut().chain(&mut line.spans) {
                            span.style.dim = true;
                        }
                    }

                    Piece::folded(first, line, 0)
                }
                Block::Table(table) => Piece::table(first, table),
            });
        }

        pieces
    }

    /// Ends the text the model was writing.
    pub fn end_text(&mut self) {
        let partial = std::mem::take(&mut self.partial);

        self.line(&clean(&partial));
        let last = self.markdown.finish();
        self.write_blocks(last);
        self.markdown = Markdown::default();
        self.speaking = false;
        self.blank = 0;
    }

    pub fn tool_started(&mut self, name: &str, args: Option<&Value>, live: bool) {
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
            since: live.then(Instant::now),
            replacement: args
                .filter(|_| name == "edit")
                .and_then(Replacement::from_args),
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
                since: None,
                replacement: None,
            },
        };

        let mark = if failed {
            Line::of("✗ ", Style::color(Color::Red))
        } else {
            Line::of("✓ ", Style::color(Color::Green))
        };
        let mut heading = called_line(&call, mark);
        if let Some(since) = call.since {
            let seconds = since.elapsed().as_secs();
            if seconds > 0 {
                heading.push(format!(" · {seconds}s"), Style::DIM);
            }
        }

        let mut tool = Tool::new(heading, result, failed, name == "read");
        if !failed && let Some(edit) = call.replacement {
            tool.show_replacement(edit);
        }
        self.completed(tool);
    }

    fn completed(&mut self, tool: Tool) {
        if self.last != Last::Tool {
            self.apart();
        }

        self.written.push(Piece::tool(tool));
        self.last = Last::Tool;
    }

    pub fn activity(&self) -> String {
        match self.calls.as_slice() {
            [one] => format!("running {}", one.name),
            [_, _, ..] => format!("running {} tools", self.calls.len()),
            [] if self.speaking || !self.partial.is_empty() => match self.voice {
                Voice::Answer => "responding".to_string(),
                Voice::Thought => "thinking".to_string(),
            },
            [] => "working".to_string(),
        }
    }

    /// Says that the tools that did not return will not.
    pub fn stop_calls(&mut self) {
        for call in std::mem::take(&mut self.calls) {
            let heading = called_line(&call, Line::of("– ", Style::DIM));
            self.completed(Tool::new(heading, "did not return", true, false));
        }
    }

    /// Something to know that nobody said.
    pub fn notice(&mut self, text: &str) {
        self.told(text, Style::DIM);
    }

    /// Something that went wrong.
    pub fn error(&mut self, text: &str) {
        self.write_notice(text, Style::color(Color::Red), Mark::Error);
    }

    /// What was asked of rumbo, the provider, or an extension, as it says
    /// it.
    pub fn answer(&mut self, text: &str) {
        self.told(text, Style::PLAIN);
    }

    /// Lines that go on from the ones before when those are of the same
    /// kind, so what one thing says in several pieces reads as one.
    fn told(&mut self, text: &str, style: Style) {
        self.write_notice(text, style, Mark::None);
    }

    fn write_notice(&mut self, text: &str, style: Style, mut mark: Mark) {
        self.end_text();

        if matches!(self.last, Last::Intro | Last::Block | Last::Tool) {
            self.written.push(Piece::default());
        }

        self.last = Last::Notice;

        let text = clean(text);

        for line in text.trim_matches('\n').lines() {
            let blank = line.len() - line.trim_start().len();
            let first = Line::of(UNDER, style);

            self.written
                .push(Piece::folded(first, Line::of(line, style), blank).marked(mark));
            mark = Mark::None;
        }
    }

    /// Sets what follows apart from what there is.
    fn apart(&mut self) {
        self.end_text();

        if self.last != Last::Nothing {
            self.written.push(Piece::default());
        }

        self.last = Last::Block;
    }

    /// What is not finished: the line the model is writing, and the tools
    /// it waits for.
    fn unfinished(&self) -> Vec<Piece> {
        // A preview must not advance the table or the language parser.
        let mut preview = self.markdown.clone();
        let mut blocks = Vec::new();
        if !self.partial.is_empty() {
            blocks = preview.push(&clean(&self.partial));
        }
        blocks.extend(preview.finish());
        let mut pieces = self.spoken(blocks);

        if !self.calls.is_empty() && self.last != Last::Tool {
            pieces.push(Piece::default());
        }

        for call in &self.calls {
            pieces.push(Piece::cut(called_line(
                call,
                Line::of("◌ ", Style::color(Color::Cyan)),
            )));

            if !call.progress.is_empty() {
                let progress = format!("{RESULT}{}", call.progress);

                pieces.push(Piece::cut(Line::of(progress, Style::DIM)));
            }
        }

        pieces
    }
}

fn called_line(call: &Call, mark: Line) -> Line {
    let line = mark.with(&call.name, Style::BOLD);

    if call.subject.is_empty() {
        return line;
    }

    line.with(format!(" {}", call.subject), Style::PLAIN)
}
