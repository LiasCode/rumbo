//! Has a model work on a task in a session, which is all it takes for the
//! work to be kept, and to go on later from where it was left:
//!
//!     cargo run -p rumbo-session --example task -- <data> new <model> <task> <provider command...>
//!     cargo run -p rumbo-session --example task -- <data> <session> <model> <task> <provider command...>
//!
//! The first starts a session under the directory `data` and prints its
//! id; the second goes on in that session with another task, or, when the
//! task is empty, continues its last run where it stopped. Ctrl-C cancels
//! a run, which leaves it to be continued.

use std::io::Write;
use std::sync::Arc;

use rumbo_core::tools::Tools;
use rumbo_core::{CancellationToken, Event, Loop, Observer, SYSTEM_PROMPT, Tool};
use rumbo_provider::{Listener, Pool, ProviderModel, RETRY_WAITS, Report};
use rumbo_session::{Ending, New, Recorder, Session, Stamp, Store, System};

/// What follows a run: the recorder, which keeps it in the session, and
/// the terminal, which shows the model's text. The loop reports to one
/// observer, so the two are told through this.
struct Followers {
    recorder: Recorder,
}

impl Observer for Followers {
    fn event(&self, event: Event<'_>) {
        if let Event::Text(text) = event {
            print!("{text}");

            let _ = std::io::stdout().flush();
        }

        self.recorder.event(event);
    }
}

impl Listener for Followers {
    fn report(&self, report: Report<'_>) {
        self.recorder.report(report);
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    let [data, session, model, task, command @ ..] = args.as_slice() else {
        return Err("usage: task <data> <session|new> <model> <task> <provider command...>".into());
    };

    let dir = std::env::current_dir()?;
    let store = Store::new(data);

    // A session is opened for this process alone. A new one is its
    // directory, and what it is called and uses.
    let session: Session = if session == "new" {
        store.create(New {
            dir: dir.display().to_string(),
            title: task.clone(),
            provider: "example".to_string(),
            model: model.clone(),
            options: None,
        })?
    } else {
        store.open(session)?
    };

    let session = Arc::new(session);
    let tools = Tools::new();
    let offered: Vec<Arc<dyn Tool>> = tools.all();

    // What the model is sent besides the conversation is recorded too,
    // when it is not what the session already has.
    let system = System {
        text: SYSTEM_PROMPT.to_string(),
        tools: offered.iter().map(|tool| tool.def()).collect(),
    };

    // The conversation comes from the entries of the session, with what
    // starts this run added to them: the task, or that it goes on.
    let mut conversation = if task.is_empty() {
        session.resume(&system, Vec::new())?
    } else {
        session.begin(&system, Vec::new(), task, &[])?
    };

    let cancel = CancellationToken::new();

    // The recorder stops the run when it cannot keep what the run does.
    let followers = Arc::new(Followers {
        recorder: Recorder::new(
            session.clone(),
            Stamp {
                provider: "example".to_string(),
                model: model.clone(),
                options: None,
                max_tokens: None,
            },
            cancel.clone(),
        ),
    });

    let provider = Arc::new(Pool::new(
        command.to_vec(),
        None,
        Arc::new(|line: &str| eprintln!("[provider] {line}")),
    ));

    let agent_loop = Loop {
        model: Arc::new(ProviderModel {
            provider: provider.clone(),
            model: model.clone(),
            options: None,
            max_tokens: None,
            retry_waits: RETRY_WAITS.to_vec(),
            listener: followers.clone(),
        }),
        tools: offered,
        system: system.text.clone(),
        dir,
        observer: followers.clone(),
        inbox: None,
        asker: None,
        compactor: None,
        max_turns: None,
    };

    let interrupted = cancel.clone();

    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            interrupted.cancel();
        }
    });

    let ended = agent_loop.run(&mut conversation, &cancel).await;

    // Every run leaves its ending in the session, which is what says
    // later whether there is something to continue.
    let ending = match (&ended, followers.recorder.failed()) {
        (_, Some(unrecorded)) => Ending::Failed(unrecorded.to_string()),
        (Ok(()), None) => Ending::Done,
        (Err(_), None) if cancel.is_cancelled() => Ending::Cancelled,
        (Err(error), None) => Ending::Failed(error.to_string()),
    };

    session.finish(&ending)?;

    println!();
    eprintln!("[session {}: {ending:?}]", session.info().id);

    provider.close().await;
    tools.close();

    Ok(())
}
