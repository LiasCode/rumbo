//! How the system asks rumbo to end, which differs between systems, and
//! what the terminal's interrupt does, which is nothing: the front end
//! decides what Ctrl-C means and cancels through the protocol, so the
//! interrupt must not end the host under it.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use rumbo_core::CancellationToken;

/// What says whether the system asked rumbo to end.
pub struct Watch {
    code: Arc<AtomicI32>,
}

impl Watch {
    /// The exit code a shell gives a process the system ended, once the
    /// system asked rumbo to end.
    pub fn code(&self) -> Option<i32> {
        Some(self.code.load(Ordering::Acquire)).filter(|code| *code != 0)
    }
}

/// The exit code of a process a signal ended, as a shell says it.
const SIGNALLED: i32 = 128;

/// Listens for the system asking rumbo to end, and cancels `stop` when it
/// does. From here on the terminal's interrupt is heard and not acted on.
#[cfg(unix)]
pub fn watch(stop: CancellationToken) -> io::Result<Watch> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;

    let code = Arc::new(AtomicI32::new(0));
    let told = code.clone();

    tokio::spawn(async move {
        let ended_by = loop {
            tokio::select! {
                _ = interrupt.recv() => {}
                _ = terminate.recv() => break SignalKind::terminate(),
                _ = hangup.recv() => break SignalKind::hangup(),
            }
        };

        told.store(SIGNALLED + ended_by.as_raw_value(), Ordering::Release);
        stop.cancel();
    });

    Ok(Watch { code })
}

/// Listens for the system asking rumbo to end, and cancels `stop` when it
/// does: its console is closed, or the user logs off, or the system shuts
/// down. From here on Ctrl-C and Ctrl-Break are heard and not acted on.
#[cfg(windows)]
pub fn watch(stop: CancellationToken) -> io::Result<Watch> {
    use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close, ctrl_logoff, ctrl_shutdown};

    /// What Unix calls the signal that asks a process to end.
    const TERMINATE: i32 = 15;

    let mut interrupt = ctrl_c()?;
    let mut pause = ctrl_break()?;
    let mut close = ctrl_close()?;
    let mut logoff = ctrl_logoff()?;
    let mut shutdown = ctrl_shutdown()?;

    let code = Arc::new(AtomicI32::new(0));
    let told = code.clone();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = interrupt.recv() => {}
                _ = pause.recv() => {}
                _ = close.recv() => break,
                _ = logoff.recv() => break,
                _ = shutdown.recv() => break,
            }
        }

        told.store(SIGNALLED + TERMINATE, Ordering::Release);
        stop.cancel();
    });

    Ok(Watch { code })
}
