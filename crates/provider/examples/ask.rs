//! Connects a provider to the loop of the core, which is all it takes to
//! have a model work on a task:
//!
//!     cargo run -p rumbo-provider --example ask -- <model> <task> <provider command...>
//!
//! The provider is any program that speaks the Agent Provider Protocol
//! (docs/protocol.md). The model works in the current directory with the
//! core's own tools, and what it says is printed as it is written.

use std::io::Write;
use std::sync::Arc;

use rumbo_core::tools::Tools;
use rumbo_core::{CancellationToken, Conversation, Event, Loop, Observer, SYSTEM_PROMPT};
use rumbo_provider::{Listener, Pool, ProviderModel, RETRY_WAITS, Report};

/// Prints what the loop reports: the model's text as it comes, and one line
/// for each tool call.
struct Print;

impl Observer for Print {
    fn event(&self, event: Event<'_>) {
        match event {
            Event::Text(text) => {
                print!("{text}");

                let _ = std::io::stdout().flush();
            }
            Event::ToolStarted(call) => eprintln!("\n[{} {}]", call.name, call.args),
            Event::ToolFinished { result, took, .. } => {
                let outcome = if result.is_error { "failed" } else { "done" };

                eprintln!(
                    "[{outcome} in {} ms, {} bytes]",
                    took.as_millis(),
                    result.text.len()
                );
            }
            Event::Notice(text) => eprintln!("[{text}]"),
            _ => {}
        }
    }
}

/// Prints what the provider layer reports, which the loop knows nothing of:
/// what each request cost, and the requests that are sent again.
impl Listener for Print {
    fn report(&self, report: Report<'_>) {
        match report {
            Report::Thought(text) => eprint!("{text}"),
            Report::Answered { usage, took, .. } => eprintln!(
                "\n[{} tokens in, {} from the cache, {} out, {} ms]",
                usage.input + usage.cache_write,
                usage.cache_read,
                usage.output,
                took.as_millis()
            ),
            Report::Retrying { error, wait } => {
                eprintln!(
                    "[request failed ({error}); retrying in {} s]",
                    wait.as_secs()
                );
            }
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);

    let (Some(model), Some(task)) = (args.next(), args.next()) else {
        return Err("usage: ask <model> <task> <provider command...>".into());
    };

    // The provider is a process of its own. Its diagnostics are for the
    // person, so they go to the terminal.
    let provider = Arc::new(Pool::new(
        args.collect(),
        None,
        Arc::new(|line: &str| eprintln!("[provider] {line}")),
    ));

    // The loop asks a model for each message. A provider becomes one with
    // what the loop does not know: which model, and when to try again.
    let model = ProviderModel {
        provider: provider.clone(),
        model,
        options: None,
        max_tokens: None,
        retry_waits: RETRY_WAITS.to_vec(),
        listener: Arc::new(Print),
    };

    let tools = Tools::new();

    let agent_loop = Loop {
        model: Arc::new(model),
        tools: tools.all(),
        system: SYSTEM_PROMPT.to_string(),
        dir: std::env::current_dir()?,
        observer: Arc::new(Print),
        inbox: None,
        asker: None,
        compactor: None,
        max_turns: None,
    };

    // The conversation starts with the task, and the loop adds the rest.
    let mut conversation = Conversation::new();

    conversation.say(task);

    let ended = agent_loop
        .run(&mut conversation, &CancellationToken::new())
        .await;

    println!();
    provider.close().await;
    tools.close();

    Ok(ended?)
}
