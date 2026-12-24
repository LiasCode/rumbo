use std::env;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::sync::Arc;

use rumbo_core::CancellationToken;
use rumbo_plain::Terminal;
use rumbo_session::Store;
use rumbo_tui::{Sessions, Stored, To};
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncWrite, BufReader, DuplexStream, ReadHalf, WriteHalf,
};
use tokio::task::JoinHandle;

use crate::args::Flags;
use crate::error::Error;
use crate::home::Home;
use crate::programs::{BuiltIn, Frontend, Program};
use crate::sessions;
use crate::signals::{self, Ended, Interrupts};
use crate::start::{self, Start};

/// Is the host of the front end chosen until it disconnects. It returns
/// the exit code of rumbo, which is the front end's unless the system
/// ended the host.
pub async fn launch(flags: Flags) -> Result<i32, Error> {
    let home = Home::find()?;
    let mut start = start::resolve(home.clone(), flags, env::current_dir()?, false).await?;

    let Some(frontend) = start.frontend.take() else {
        return Err(Error::said("there is no front end to start"));
    };

    let stop = CancellationToken::new();
    let (ended, interrupts) = signals::watch(stop.clone())?;

    match frontend {
        Frontend::BuiltIn { which, .. } => {
            built_in(which, start, Hosts::new(home, stop), &ended, interrupts).await
        }

        Frontend::Program(program) => attached(&program, start, stop, &ended).await,
    }
}

/// Starts a front end that is a program of its own, and is its host.
async fn attached(
    frontend: &Program,
    mut start: Start,
    stop: CancellationToken,
    ended: &Ended,
) -> Result<i32, Error> {
    let (process, ends) = rumbo_frontend::start(&frontend.command).map_err(|error| {
        let program = frontend.command.first().map_or("", String::as_str);

        Error::said(format!("the front end {program:?} did not start: {error}"))
    })?;

    start.settings.frontend_pid = process.pid();

    let served = serve_on(ends.reader, ends.writer, start, stop).await;

    match (served, ended.code()) {
        // The connection is closed, and the front end ends by itself,
        // leaving the terminal as it found it.
        (_, Some(code)) => {
            process.wait().await;

            Ok(code)
        }

        (Ok(()), None) => Ok(process.wait().await),

        // A front end that did not open the connection, or whose
        // connection broke, is stopped.
        (Err(error), None) => {
            process.kill().await;

            Err(error)
        }
    }
}

/// How much of what one end of the protocol wrote waits for the other to
/// read it, when both ends are in this program.
const BETWEEN: usize = 1 << 16;

/// What a front end that is part of this program reads, and what it writes.
type Reads = BufReader<ReadHalf<DuplexStream>>;
type Writes = WriteHalf<DuplexStream>;

/// The hosts of a front end that is part of this program. It is still a front
/// end like any other: the two speak the protocol, over a stream that never
/// leaves the process. A host is one session, so another session is another
/// host.
struct Hosts {
    home: Home,
    /// Ends all of them, when the system asks rumbo to end.
    stop: CancellationToken,
    /// The last is the one of the session shown. Those before it are of the
    /// sessions the person left, and are ending.
    started: Vec<JoinHandle<Result<(), Error>>>,
}

impl Hosts {
    fn new(home: Home, stop: CancellationToken) -> Self {
        Self {
            home,
            stop,
            started: Vec::new(),
        }
    }

    fn start(&mut self, start: Start) -> (Reads, Writes) {
        let (host, front_end) = tokio::io::duplex(BETWEEN);
        let (host_reads, host_writes) = tokio::io::split(host);
        let (reads, writes) = tokio::io::split(front_end);
        let serving = serve_on(host_reads, host_writes, start, self.stop.clone());

        self.started.push(tokio::spawn(serving));

        (BufReader::new(reads), writes)
    }

    /// Waits for all of them to end, and says how the last did.
    async fn ended(&mut self) -> Result<(), Error> {
        let mut last = Ok(());

        for host in self.started.drain(..) {
            last = host.await.map_err(io::Error::other)?;
        }

        last
    }

    async fn go(&mut self, to: &To) -> Result<(Reads, Writes), Error> {
        let (flags, dir) = match to {
            To::New { dir } => (Flags::default(), PathBuf::from(dir)),

            To::Stored(id) => {
                // It may be one the person left just now, which is not free
                // until its host ended.
                let shown = self.started.pop();
                let _ = self.ended().await;

                self.started.extend(shown);

                let flags = Flags {
                    session: Some(id.clone()),
                    ..Flags::default()
                };

                (flags, env::current_dir()?)
            }
        };

        let start = start::resolve(self.home.clone(), flags, dir, true).await?;
        let (mut reads, writes) = self.start(start);

        // A host speaks first, so one that says nothing did not start, and
        // its end says why.
        if reads.fill_buf().await?.is_empty()
            && let Some(host) = self.started.pop()
        {
            host.await.map_err(io::Error::other)??;

            return Err(Error::said("the session did not open"));
        }

        Ok((reads, writes))
    }
}

impl Sessions for Hosts {
    type Reader = Reads;
    type Writer = Writes;

    fn list(&self, dir: Option<&str>) -> Result<Vec<Stored>, String> {
        sessions::to_find(&Store::new(&self.home.data), dir).map_err(|error| error.to_string())
    }

    async fn open(&mut self, to: &To) -> Result<(Reads, Writes), String> {
        self.go(to).await.map_err(|error| error.to_string())
    }
}

/// Is the host of a front end rumbo comes with, and of each session the
/// person goes to from it.
async fn built_in(
    which: BuiltIn,
    start: Start,
    mut hosts: Hosts,
    ended: &Ended,
    interrupts: Interrupts,
) -> Result<i32, Error> {
    let (reads, writes) = hosts.start(start);

    let shown = match which {
        BuiltIn::Plain => {
            let terminal = Terminal {
                input: tokio::io::stdin(),
                interactive: std::io::stdin().is_terminal(),
                out: tokio::io::stdout(),
                status: tokio::io::stderr(),
                interrupts,
            };

            rumbo_plain::run(reads, writes, terminal).await
        }

        // It hears the terminal's interrupt as any other key.
        BuiltIn::Tui => rumbo_tui::attach(reads, writes, &mut hosts).await,
    };

    // A host ends when its front end goes away, so all are waited for.
    let served = hosts.ended().await;

    if let Some(code) = ended.code() {
        return Ok(code);
    }

    match (served, shown) {
        (Ok(()), Ok(code)) => Ok(code),

        // A front end that only saw its host go away has nothing to add
        // to why the host did.
        (Err(error), Ok(_) | Err(rumbo_plain::Error::Closed)) => Err(error),
        (_, Err(error)) => Err(Error::said(error.to_string())),
    }
}

/// Is the host of the front end that started rumbo, such as an editor: the
/// protocol is on stdin and stdout.
pub async fn serve(flags: Flags) -> Result<i32, Error> {
    let start = start::resolve(Home::find()?, flags, env::current_dir()?, true).await?;

    let stop = CancellationToken::new();
    let (ended, _interrupts) = signals::watch(stop.clone())?;

    let served = serve_on(tokio::io::stdin(), tokio::io::stdout(), start, stop).await;

    match ended.code() {
        Some(code) => Ok(code),
        None => served.map(|()| 0),
    }
}

/// Is the host of the front end at the other end of `reader` and `writer`.
async fn serve_on<R, W>(
    reader: R,
    writer: W,
    start: Start,
    stop: CancellationToken,
) -> Result<(), Error>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let chosen = Arc::new(start.chosen);

    rumbo_agent::serve(reader, writer, start.settings, stop, chosen).await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use rumbo_session::New;
    use serde_json::{Value, json};
    use tokio::io::AsyncWriteExt;

    use super::*;

    /// The front end's end of a connection, once it said hello.
    struct Shown {
        attached: Value,
        _ends: (Reads, Writes),
    }

    async fn shown((mut reads, mut writes): (Reads, Writes)) -> Shown {
        let mut line = String::new();

        reads.read_line(&mut line).await.unwrap();

        let hello = json!({"jsonrpc": "2.0", "id": 1, "result": {"protocol": 3, "name": "test"}});

        writes
            .write_all(format!("{hello}\n").as_bytes())
            .await
            .unwrap();

        let attached: Value = serde_json::from_str(&line).unwrap();

        Shown {
            attached: attached["params"].clone(),
            _ends: (reads, writes),
        }
    }

    #[tokio::test]
    async fn a_person_goes_from_one_session_to_another_and_back() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_path_buf();
        let config = data.join("config.yaml");

        // No session is given a task, so the provider is never started.
        std::fs::write(
            &config,
            "system:\n  default_provider: none\nproviders:\n  none:\n    command: [none]\n",
        )
        .unwrap();

        let store = Store::new(&data);

        let [one, other, taken] = ["one", "other", "taken"].map(|name| {
            let made = store.create(New {
                dir: data.join(name).display().to_string(),
                title: name.to_string(),
                ..New::default()
            });

            made.unwrap()
        });

        let to = |id: &str| To::Stored(id.to_string());
        let (one_id, other_id) = (one.info().id, other.info().id);

        drop((one, other));

        let home = Home {
            config,
            data: data.clone(),
            credentials: data.join("credentials"),
            user: data.clone(),
        };

        let mut hosts = Hosts::new(home, CancellationToken::new());
        let first = shown(hosts.open(&to(&one_id)).await.unwrap()).await;

        assert_eq!(first.attached["session"], json!(one_id));

        // One that cannot be opened leaves the person where they are.
        let refused = hosts.open(&to(&taken.info().id)).await.unwrap_err();

        assert!(refused.contains("is in use"), "{refused}");
        assert!(hosts.open(&to("nothing")).await.is_err());
        assert!(store.in_use(&one_id).unwrap());

        let second = shown(hosts.open(&to(&other_id)).await.unwrap()).await;

        assert_eq!(second.attached["title"], "other");
        drop(first);

        // The one left is free again at once, however soon it is wanted.
        let back = shown(hosts.open(&to(&one_id)).await.unwrap()).await;

        assert_eq!(back.attached["session"], json!(one_id));
        drop(second);

        let new = To::New {
            dir: "/elsewhere".to_string(),
        };

        let new = shown(hosts.open(&new).await.unwrap()).await;

        assert_eq!(new.attached["dir"], "/elsewhere");
        assert_eq!(new.attached["session"], Value::Null);
        drop((back, new));

        hosts.ended().await.unwrap();

        let listed = |dir: Option<&str>| {
            let mut titles: Vec<(String, bool)> = hosts
                .list(dir)
                .unwrap()
                .into_iter()
                .map(|stored| (stored.title, stored.in_use))
                .collect();

            titles.sort();

            titles
        };

        let free = |title: &str| (title.to_string(), false);
        let here = data.join("one").display().to_string();

        assert_eq!(listed(Some(&here)), [free("one")]);
        assert_eq!(
            listed(None),
            [free("one"), free("other"), ("taken".to_string(), true)]
        );
    }
}
