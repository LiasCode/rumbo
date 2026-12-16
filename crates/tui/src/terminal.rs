use std::io::{self, BufWriter, IsTerminal, Stdout};
use std::thread;

use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::{cursor, execute, terminal};
use rumbo_client::Error;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;

use crate::app::{self, NAME, Terminal};

/// How many keys wait to be taken. What reads them waits when there are
/// more, as when much is pasted on a terminal that tells it as keys.
const WAITING: usize = 256;

/// Is the front end of the host that writes `reader` and reads `writer`, at
/// the terminal of this program, which it leaves as it found it.
pub async fn attach<R, W>(reader: R, writer: W) -> Result<i32, Error>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(Error::Config(format!(
            "the front end {NAME} needs a terminal; -f plain works without one"
        )));
    }

    let taken = Taken::new()?;
    let size = terminal::size()?;
    let (pressed, events) = mpsc::channel(WAITING);

    // Reading the terminal waits, so it has a thread of its own, which ends
    // with the program.
    thread::spawn(move || {
        while let Ok(event) = event::read() {
            if pressed.blocking_send(event).is_err() {
                break;
            }
        }
    });

    let ended = app::run(
        reader,
        writer,
        Terminal {
            out: BufWriter::new(io::stdout()),
            size,
            events,
        },
    )
    .await;

    drop(taken);

    ended
}

/// The terminal while this front end has it: each key is told as it is
/// pressed, and what is pasted is told as that.
struct Taken {
    out: Stdout,
}

impl Taken {
    fn new() -> io::Result<Self> {
        terminal::enable_raw_mode()?;

        let mut out = io::stdout();

        // A terminal that does not know one of these goes on without it.
        let _ = execute!(out, EnableBracketedPaste);

        let _ = execute!(
            out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        );

        Ok(Self { out })
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        let _ = execute!(self.out, PopKeyboardEnhancementFlags);
        let _ = execute!(self.out, DisableBracketedPaste, cursor::Show);
        let _ = terminal::disable_raw_mode();
    }
}
