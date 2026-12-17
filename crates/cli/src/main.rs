//! The rumbo program: the command line, and the place where what the user
//! chose is read and the parts are put together. It finds the session, the
//! provider, and the front end a start uses, starts the front end, and
//! hands the harness (`rumbo-agent`) what it needs.

mod args;
mod browser;
mod chosen;
mod commands;
mod edit;
mod extend;
mod frontends;
mod host;
mod installer;
mod output;
mod plugins;
mod programs;
mod provide;
mod sessions;
mod signals;
mod start;
mod system;
mod update;

use std::env;
use std::future::Future;
use std::process;

use rumbo_cli::{config, error, home};

use args::Command;
use error::Error;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();

    let code = match run(&args) {
        Ok(code) => code,

        Err(error) => {
            eprintln!("rumbo: {error}");

            1
        }
    };

    process::exit(code);
}

/// Does what the command line asks, and returns the exit code.
fn run(args: &[String]) -> Result<i32, Error> {
    match args::parse(args)? {
        Command::Help => {
            print!("{}", args::USAGE);

            Ok(0)
        }

        Command::Version => {
            println!("rumbo {}", env!("CARGO_PKG_VERSION"));

            Ok(0)
        }

        Command::Update(version) => update::run(version),
        Command::Sessions(asked) => sessions::run(asked),
        Command::Plugins(asked) => wait(installer::run(asked)),
        Command::Chosen(asked) => wait(commands::run(asked)),
        Command::Launch(flags) => wait(host::launch(flags)),
        Command::Serve(flags) => wait(host::serve(flags)),
        Command::Provide(which) => wait(provide::run(which)),
        Command::Extend(command) => wait(extend::run(command)),
    }
}

/// Runs a host, or a provider, to its end.
fn wait(running: impl Future<Output = Result<i32, Error>>) -> Result<i32, Error> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;

    let ended = runtime.block_on(running);

    // What still waits to read the terminal is left behind: nothing more
    // is read once it ended.
    runtime.shutdown_background();

    ended
}
