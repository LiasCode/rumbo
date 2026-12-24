use rumbo_client::wire::{self, Event, RunParams};
use rumbo_client::{Error, Tally, first_line, subject};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::connection::{Host, Step};

/// The exit code of a run that the person cancelled, which is the one a
/// shell gives a program the terminal's interrupt ended.
const CANCELLED: i32 = 130;

/// What the front end has of the person: where they write, and where they
/// read.
pub struct Terminal<I, O, S> {
    /// What the person types, or what was piped in.
    pub input: I,
    /// Whether a person is there to type, which a pipe has not.
    pub interactive: bool,
    /// Where the model's text goes.
    pub out: O,
    /// Where what happens meanwhile goes.
    pub status: S,
    /// Each time the person interrupts, with Ctrl-C.
    pub interrupts: mpsc::Receiver<()>,
}

/// Is the front end of the host that writes `reader` and reads `writer`,
/// and returns the exit code of the program.
///
/// It works on what the person already asked for, or on what was piped
/// in, and ends with it. With a person at the terminal and nothing asked
/// yet, it asks for objectives a line at a time, until the input ends.
pub async fn run<R, W, I, O, S>(
    reader: R,
    writer: W,
    terminal: Terminal<I, O, S>,
) -> Result<i32, Error>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    I: AsyncRead + Unpin,
    O: AsyncWrite + Unpin,
    S: AsyncWrite + Unpin,
{
    let (host, attached) = Host::open(reader, writer).await?;

    let Terminal {
        mut input,
        interactive,
        out,
        status,
        interrupts,
    } = terminal;

    let mut front = Plain {
        host,
        out,
        status,
        interrupts,
        mid_line: false,
        mid_thought: false,
        announced: false,
    };

    if attached.resume {
        let resume = RunParams {
            resume: true,
            ..RunParams::default()
        };

        return front.run(&resume).await;
    }

    if let Some(objective) = attached.objective.filter(|objective| !objective.is_empty()) {
        return front.objective(&objective).await;
    }

    if !interactive {
        let mut piped = String::new();
        let read = input.read_to_string(&mut piped).await;

        if read.is_err() || piped.trim().is_empty() {
            front.line("rumbo: no objective given").await?;

            return Ok(1);
        }

        return front.objective(piped.trim()).await;
    }

    front.prompt(input).await
}

struct Plain<R, W, O, S> {
    host: Host<R, W>,
    out: O,
    status: S,
    interrupts: mpsc::Receiver<()>,
    /// Whether the last text written did not end its line.
    mid_line: bool,
    /// Whether the last status written did not, as when what the model
    /// thinks is cut.
    mid_thought: bool,
    /// Whether the id of the session has been shown.
    announced: bool,
}

impl<R, W, O, S> Plain<R, W, O, S>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    O: AsyncWrite + Unpin,
    S: AsyncWrite + Unpin,
{
    /// Works on one objective.
    async fn objective(&mut self, text: &str) -> Result<i32, Error> {
        let params = RunParams {
            objective: Some(text),
            ..RunParams::default()
        };

        self.run(&params).await
    }

    /// Follows one run to its end, and returns the exit code it ends the
    /// program with. An interrupt cancels it.
    async fn run(&mut self, params: &RunParams<'_>) -> Result<i32, Error> {
        let mut usage = Tally::default();
        let id = self.host.start(params).await?;

        let result = loop {
            match self.host.step(id, &mut self.interrupts).await? {
                Step::Event(event) => {
                    usage.turn(&event);
                    self.show(&event).await?;
                }

                Step::Ended(result) => break result,

                Step::Refused(why) => {
                    self.line(&format!("rumbo: {why}")).await?;

                    return Ok(1);
                }
            }
        };

        if let Some(session) = result.session.as_ref().filter(|_| !self.announced) {
            self.line(&format!("session: {session}")).await?;
            self.announced = true;
        }

        self.line(&format!("tokens: {usage}")).await?;

        if let Some(context) = usage.context() {
            self.line(&context).await?;
        }

        match result.status.as_str() {
            wire::STATUS_DONE => Ok(0),

            wire::STATUS_CANCELLED => {
                self.line("cancelled").await?;

                Ok(CANCELLED)
            }

            _ => {
                let why = result.error.unwrap_or_else(|| "the run failed".to_string());

                self.line(&format!("rumbo: {why}")).await?;

                Ok(1)
            }
        }
    }

    /// Reads objectives a line at a time until the input ends. A run that
    /// failed does not end the prompt, and an interrupt between two runs
    /// does.
    async fn prompt(&mut self, input: impl AsyncRead + Unpin) -> Result<i32, Error> {
        let mut lines = BufReader::new(input).lines();
        let mut listening = true;

        loop {
            self.status.write_all(b"\n> ").await?;
            self.status.flush().await?;

            let line = loop {
                tokio::select! {
                    line = lines.next_line() => break line?,

                    interrupt = self.interrupts.recv(), if listening => {
                        if interrupt.is_some() {
                            self.line("").await?;

                            return Ok(CANCELLED);
                        }

                        listening = false;
                    }
                }
            };

            let Some(line) = line else {
                self.line("").await?;

                return Ok(0);
            };

            if !line.trim().is_empty() {
                self.objective(line.trim()).await?;
            }
        }
    }

    async fn show(&mut self, event: &Event) -> Result<(), Error> {
        match event.kind.as_str() {
            wire::EVENT_TEXT => {
                self.end_thought().await?;
                self.out.write_all(event.text.as_bytes()).await?;
                self.out.flush().await?;
                self.mid_line = !event.text.ends_with('\n');
            }

            wire::EVENT_THOUGHT => {
                self.end_line().await?;
                self.status.write_all(event.text.as_bytes()).await?;
                self.status.flush().await?;
                self.mid_thought = !event.text.ends_with('\n');
            }

            wire::EVENT_CONTEXT => {
                self.line(&format!("context: {}", event.sections.join(", ")))
                    .await?;
            }

            wire::EVENT_TOOL_STARTED => {
                let name = &event.name;

                let call = match subject(event.args.as_ref()) {
                    Some(subject) => format!("> {name} {subject}"),
                    None => format!("> {name}"),
                };

                self.line(&call).await?;
            }

            wire::EVENT_TOOL_FINISHED if event.failed => {
                let why = first_line(&event.result);

                self.line(&format!("  failed: {why}")).await?;
            }

            wire::EVENT_LOG => self.line(&event.text).await?,

            _ => {}
        }

        Ok(())
    }

    /// Ends the line the model's text was left in.
    async fn end_line(&mut self) -> Result<(), Error> {
        if self.mid_line {
            self.out.write_all(b"\n").await?;
            self.out.flush().await?;
            self.mid_line = false;
        }

        Ok(())
    }

    /// Ends the line what it thinks was left in.
    async fn end_thought(&mut self) -> Result<(), Error> {
        if self.mid_thought {
            self.status.write_all(b"\n").await?;
            self.status.flush().await?;
            self.mid_thought = false;
        }

        Ok(())
    }

    /// Writes a line of status, after ending the one before.
    async fn line(&mut self, text: &str) -> Result<(), Error> {
        self.end_line().await?;
        self.end_thought().await?;

        self.status
            .write_all(format!("{text}\n").as_bytes())
            .await?;
        self.status.flush().await?;

        Ok(())
    }
}
