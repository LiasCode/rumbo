use std::io::{self, BufWriter, IsTerminal};
use std::thread;

use crossterm::{event, terminal};
use rumbo_client::Error;
use tokio::sync::mpsc;

use crate::app::{self, NAME, Terminal};
use crate::editor;
use crate::sessions::Sessions;

/// How many keys wait to be taken. What reads them waits when there are
/// more, as when much is pasted on a terminal that tells it as keys.
const WAITING: usize = 256;

/// Is the front end of the host that writes `reader` and reads `writer`, at
/// the terminal of this program, which it leaves as it found it. The person
/// goes to other sessions through `sessions`.
pub async fn attach<S: Sessions>(
    reader: S::Reader,
    writer: S::Writer,
    sessions: &mut S,
) -> Result<i32, Error> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(Error::Config(format!(
            "the front end {NAME} needs a terminal; -f plain works without one"
        )));
    }

    let raw = Raw::new()?;
    let size = terminal::size()?;
    let (pressed, events) = mpsc::channel(WAITING);
    let (requests, waiting) = std::sync::mpsc::channel::<Option<editor::Request>>();
    let editor = std::env::var("EDITOR").unwrap_or_default();

    // Reading the terminal waits, so it has a thread of its own, which ends
    // with the program.
    thread::spawn(move || {
        while let Ok(event) = event::read() {
            let pause = editor::requested(&event);
            if pressed.blocking_send(event).is_err() {
                break;
            }

            if pause {
                match waiting.recv() {
                    Ok(Some(request)) => {
                        let result = editor::edit(&editor, &request.draft);
                        let _ = request.reply.send(result);
                    }
                    Ok(None) => {}
                    Err(_) => break,
                }
            }
        }
    });

    let ended = app::run_with_editor(
        reader,
        writer,
        Terminal {
            out: BufWriter::new(io::stdout()),
            size,
            events,
        },
        sessions,
        Some(requests),
    )
    .await;

    drop(raw);

    ended
}

/// The terminal while it tells each key as it is pressed.
struct Raw;

impl Raw {
    fn new() -> io::Result<Self> {
        terminal::enable_raw_mode()?;

        Ok(Self)
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
    }
}
