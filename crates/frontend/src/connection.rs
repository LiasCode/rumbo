use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use rumbo_core::{CancellationToken, Said};
use rumbo_jsonrpc::{self as jsonrpc, Incoming};
use serde::Serialize;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

use crate::dialog::{Questions, Talk};
use crate::host::{Finished, Host, Invocation, Owner};
use crate::run::Run;
use crate::teller::Teller;
use crate::wire::{self, Attached, VERSION};

/// The id of the request that opens the connection. The questions the host
/// asks have the ids after it.
const HELLO: i64 = 1;

/// Why a connection with a front end could not be opened, or ended badly.
#[derive(Debug, thiserror::Error)]
pub enum FrontendError {
    #[error("the front end closed the connection before it answered initialize")]
    Closed,
    #[error("the front end refused to start: {0}")]
    Refused(String),
    #[error("the front end's answer to initialize could not be read: {0}")]
    Unreadable(#[from] serde_json::Error),
    #[error("front end {name:?} speaks protocol {theirs}, host speaks {VERSION}")]
    Version { name: String, theirs: u32 },
    #[error("the connection with the front end failed: {0}")]
    Io(#[from] std::io::Error),
}

/// The host's end of the protocol with one front end, over whatever carries
/// the lines: the front end's own streams when the host started it, or the
/// host's stdin and stdout when the front end started the host.
pub struct Connection {
    lines: Lines<BufReader<Box<dyn AsyncRead + Send + Unpin>>>,
    shared: Arc<Shared>,
    name: String,
    config: Option<Value>,
}

/// What the connection and the work it starts both reach.
struct Shared {
    outbox: Outbox,
    /// What the person was asked and has not answered yet.
    questions: Arc<Questions>,
    /// The run in progress. A host is one session, which has one run at a
    /// time.
    running: Mutex<Option<Arc<Run>>>,
    /// What gives up each request that is answered in the background, by
    /// the id of the request.
    calls: Mutex<HashMap<i64, CancellationToken>>,
    /// Set to end the connection once the request in hand is answered.
    stopped: AtomicBool,
    /// Cancelled to end the connection at once.
    quit: CancellationToken,
}

/// Reaches a connection from outside it: from the host's functions, and
/// from what happens that no run did.
#[derive(Clone)]
pub struct Handle {
    shared: Arc<Shared>,
}

impl Handle {
    /// Tells the front end a diagnostic that belongs to no run, such as a
    /// line of a provider's own output. `source` says whose it is.
    pub fn log(&self, source: &'static str, text: &str) {
        self.shared.outbox.event(&wire::Event {
            kind: wire::EVENT_LOG,
            text: Some(text),
            source: Some(source),
            ..wire::Event::default()
        });
    }

    /// Tells what a function of the host does in `session` while it works.
    pub fn teller(&self, session: &str) -> Teller {
        Teller::new(self.shared.outbox.clone(), None, session)
    }

    /// Ends the connection once the request in hand is answered, which
    /// disconnects the front end. It is how a function of the host quits.
    pub fn stop(&self) {
        self.shared.stopped.store(true, Ordering::Release);
    }

    /// Ends the connection at once, as if the front end had closed it: the
    /// run in progress is cancelled, and the connection is over when it
    /// ends. It is how the host stops when the system asks it to.
    pub fn shutdown(&self) {
        self.shared.quit.cancel();
    }
}

impl Connection {
    /// Opens the connection: tells the front end that reads `writer` and
    /// writes `reader` what it is attached to, and keeps what it answers.
    /// The host speaks first.
    pub async fn open<R, W>(
        reader: R,
        writer: W,
        attached: &Attached,
    ) -> Result<Self, FrontendError>
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let (lines, written) = mpsc::unbounded_channel();

        tokio::spawn(write(writer, written));

        let outbox = Outbox {
            lines,
            follower: Arc::default(),
        };
        let reader: Box<dyn AsyncRead + Send + Unpin> = Box::new(reader);

        let mut connection = Self {
            lines: BufReader::new(reader).lines(),
            shared: Arc::new(Shared {
                questions: Arc::new(Questions::new(outbox.clone(), HELLO)),
                outbox,
                running: Mutex::new(None),
                calls: Mutex::new(HashMap::new()),
                stopped: AtomicBool::new(false),
                quit: CancellationToken::new(),
            }),
            name: String::new(),
            config: None,
        };

        connection.greet(attached).await?;

        Ok(connection)
    }

    /// What the front end calls itself.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The start configuration the front end said is in force: the one
    /// given, with its own default for every field it was not given.
    pub fn config(&self) -> Option<&Value> {
        self.config.as_ref()
    }

    pub fn handle(&self) -> Handle {
        Handle {
            shared: self.shared.clone(),
        }
    }

    /// Tells `follower` what happens, too, from now on: every event the
    /// front end is told, and how each run starts and ends, which the front
    /// end knows without being told. It is told as things happen, so it
    /// must not wait for anything. There is one at most.
    pub fn follow(&self, follower: impl Fn(&wire::Event<'_>) + Send + Sync + 'static) {
        let _ = self.shared.outbox.follower.set(Box::new(follower));
    }

    /// Does what the front end asks, with `host`, until the front end
    /// closes the connection or the connection is told to end. The run in
    /// progress is cancelled then, and waited for, and so is what is being
    /// answered in the background.
    pub async fn serve(mut self, host: Arc<dyn Host>) -> Result<(), FrontendError> {
        let mut active = JoinSet::new();
        let mut failed = None;

        while !self.shared.stopped.load(Ordering::Acquire) {
            let line = tokio::select! {
                _ = self.shared.quit.cancelled() => break,
                Some(_) = active.join_next(), if !active.is_empty() => continue,
                line = self.lines.next_line() => line,
            };

            let line = match line {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(error) => {
                    failed = Some(error);

                    break;
                }
            };

            // A line that is not a message is skipped, so a stray print
            // does not break the connection.
            if let Some(message) = Incoming::parse(&line) {
                self.shared.answer(message, &host, &mut active).await;
            }
        }

        self.shared.cancel(&wire::Cancel::default());

        for call in self.shared.calls().values() {
            call.cancel();
        }

        while active.join_next().await.is_some() {}

        self.shared.outbox.close().await;

        failed.map_or(Ok(()), |error| Err(error.into()))
    }

    /// Performs the handshake that opens the connection.
    async fn greet(&mut self, attached: &Attached) -> Result<(), FrontendError> {
        let hello = wire::Initialize {
            protocol: VERSION,
            attached,
        };

        self.shared
            .outbox
            .line(jsonrpc::request(HELLO, wire::INITIALIZE, &hello));

        let answer = loop {
            let Some(line) = self.lines.next_line().await? else {
                return Err(FrontendError::Closed);
            };

            match Incoming::parse(&line) {
                Some(message) if message.method.is_none() && message.id == Some(HELLO) => {
                    break message;
                }
                _ => {}
            }
        };

        if let Some(error) = answer.error {
            return Err(FrontendError::Refused(error.message));
        }

        let result = answer.result.as_ref().map_or("null", |result| result.get());
        let result: wire::Initialized = serde_json::from_str(result)?;

        if result.protocol != VERSION {
            return Err(FrontendError::Version {
                name: result.name,
                theirs: result.protocol,
            });
        }

        self.name = result.name;
        self.config = result.config;

        Ok(())
    }
}

impl Shared {
    /// Does what one message of the front end asks. What takes long is left
    /// working in `active`, so the next message is read meanwhile.
    async fn answer(
        self: &Arc<Self>,
        message: Incoming,
        host: &Arc<dyn Host>,
        active: &mut JoinSet<()>,
    ) {
        let missing = |text: &str| self.refuse(message.id, jsonrpc::METHOD_NOT_FOUND, text);

        match message.method.as_deref() {
            None => self.questions.answered(message),

            Some(wire::RUN) => self.start(&message, host, active),
            Some(wire::STEER) => self.steer(&message),
            Some(wire::CANCEL) => self.cancel(&message.params().unwrap_or_default()),
            Some(wire::DESCRIBE) => self.describe(&message, host, active),
            Some(wire::INVOKE) => self.invoke(&message, host, active).await,

            Some(wire::HISTORY) => match host.history() {
                Some(history) => self.told(message.id, history.as_ref().map(told)),
                None => missing("this host keeps no history"),
            },

            Some(wire::RECALL) => match host.recall() {
                Some(asked) => {
                    self.told(message.id, asked.map(|asked| wire::RecallResult { asked }))
                }
                None => missing("this host keeps nothing to recall"),
            },

            Some(wire::PROCESSES) => {
                if let Some(id) = message.id {
                    let host = host.clone();

                    self.later(id, active, async move {
                        let processes = host.processes().await?;

                        Ok(wire::ProcessesResult { processes })
                    });
                }
            }

            Some(method) => missing(&format!("unknown method: {method}")),
        }
    }

    /// Accepts a run and leaves it working.
    fn start(self: &Arc<Self>, message: &Incoming, host: &Arc<dyn Host>, active: &mut JoinSet<()>) {
        // A run continues the last one or starts on something, never both.
        let params = message.params::<wire::RunParams>().filter(|params| {
            (params.objective.is_empty() && params.files.is_empty()) == params.resume
        });

        let (Some(id), Some(params)) = (message.id, params) else {
            self.refuse(
                message.id,
                jsonrpc::INVALID_PARAMS,
                "run needs an id and either an objective, files, or resume",
            );

            return;
        };

        // Until the run is kept, so a cancel or a steer sent right after it
        // finds it, and a second run does not start beside it.
        let mut running = self.running();

        if running.is_some() {
            self.refuse(
                message.id,
                jsonrpc::INVALID_PARAMS,
                "a run is in progress; tell it with steer, or wait for it to end",
            );

            return;
        }

        let asked = Said {
            text: params.objective.clone(),
            files: params.files.clone(),
            ..Said::default()
        };

        let run = Run::new(self.outbox.clone(), self.questions.clone(), id, asked);
        let run = Arc::new(run);

        let work = match host.clone().start(params, run.clone()) {
            Ok(work) => work,
            Err(error) => {
                self.refuse(message.id, jsonrpc::INVALID_PARAMS, &error);

                return;
            }
        };

        *running = Some(run.clone());

        let shared = self.clone();

        active.spawn(async move {
            // As a task of its own, so work that breaks ends its run and
            // not the connection.
            let finished = tokio::spawn(work).await.unwrap_or_else(|_| Finished {
                session: None,
                result: Err("the run stopped unexpectedly".to_string()),
            });

            let (status, error) = match finished.result {
                _ if run.cancel().is_cancelled() => (wire::Status::Cancelled, None),
                Ok(()) => (wire::Status::Done, None),
                Err(error) => (wire::Status::Failed, Some(error)),
            };

            let result = wire::RunResult {
                status,
                error,
                session: finished.session,
            };

            shared.outbox.tell(&wire::Event {
                kind: wire::EVENT_ENDED,
                run: Some(id),
                session: result.session.as_deref(),
                status: Some(status),
                text: result.error.as_deref(),
                ..wire::Event::default()
            });

            run.deafen();
            *shared.running() = None;
            shared.outbox.result(id, &result);
        });
    }

    /// Keeps what the front end tells the run in progress, for the run to
    /// take.
    fn steer(&self, message: &Incoming) {
        let params = message
            .params::<wire::Steer>()
            .filter(|params| !params.text.trim().is_empty() || !params.files.is_empty());

        let (Some(id), Some(params)) = (message.id, params) else {
            self.refuse(
                message.id,
                jsonrpc::INVALID_PARAMS,
                "steer needs an id and a text or files",
            );

            return;
        };

        match self.find(params.run) {
            Some(run) => run.hold(
                id,
                Said {
                    text: params.text,
                    files: params.files,
                    ..Said::default()
                },
            ),
            None => self.refuse(
                message.id,
                jsonrpc::INVALID_PARAMS,
                "that run is not in progress; send it as a new task",
            ),
        }
    }

    /// Answers what the provider offers when the host knows, which may take
    /// starting the provider, without holding up what comes after.
    fn describe(
        self: &Arc<Self>,
        message: &Incoming,
        host: &Arc<dyn Host>,
        active: &mut JoinSet<()>,
    ) {
        let Some(id) = message.id else {
            return;
        };

        let host = host.clone();

        self.later(id, active, async move { host.describe().await });
    }

    /// Answers the request `id` with what `answering` comes to, in the
    /// background, unless the front end cancels it first.
    fn later<T: Serialize>(
        self: &Arc<Self>,
        id: i64,
        active: &mut JoinSet<()>,
        answering: impl Future<Output = Result<T, String>> + Send + 'static,
    ) {
        let cancel = CancellationToken::new();
        let shared = self.clone();

        shared.calls().insert(id, cancel.clone());

        active.spawn(async move {
            let answer = tokio::select! {
                _ = cancel.cancelled() => Err("cancelled before it finished".to_string()),
                answer = answering => answer,
            };

            shared.calls().remove(&id);
            shared.told(Some(id), answer);
        });
    }

    /// Calls a function. One of the host is answered before the next message
    /// is read, unless it is one that can take long. Any other talks with the
    /// person and takes as long as they do, so it never holds up the rest.
    async fn invoke(
        self: &Arc<Self>,
        message: &Incoming,
        host: &Arc<dyn Host>,
        active: &mut JoinSet<()>,
    ) {
        let Some(id) = message.id else {
            return;
        };

        let Some(params) = message
            .params::<wire::Invoke>()
            .filter(|params| !params.name.is_empty())
        else {
            self.refuse(
                message.id,
                jsonrpc::INVALID_PARAMS,
                "invoke needs the name of a function",
            );

            return;
        };

        let owner = match params.target.as_str() {
            wire::TARGET_HOST => None,
            "" | wire::TARGET_PROVIDER => Some(Owner::Provider),

            wire::TARGET_EXTENSION if !params.extension.is_empty() => {
                Some(Owner::Extension(params.extension))
            }

            wire::TARGET_EXTENSION => {
                self.refuse(
                    message.id,
                    jsonrpc::INVALID_PARAMS,
                    "invoke needs the name of the extension whose function it calls",
                );

                return;
            }

            other => {
                let why =
                    format!("there is no target {other:?}: it is provider, host, or extension");

                self.refuse(message.id, jsonrpc::INVALID_PARAMS, &why);

                return;
            }
        };

        if let Some(owner) = owner {
            let host = host.clone();

            let call = Invocation {
                owner,
                name: params.name,
                params: params.params,
            };

            let dialog = Arc::new(Talk::new(self.outbox.clone(), self.questions.clone(), id));

            self.later(id, active, async move { host.invoke(call, dialog).await });

            return;
        }

        let given = params
            .params
            .and_then(|given| serde_json::from_str(given.get()).ok());

        if host.slow(&params.name) {
            let host = host.clone();

            self.later(id, active, async move {
                host.function(&params.name, given).await
            });

            return;
        }

        let answer = tokio::select! {
            _ = self.quit.cancelled() => return,
            answer = host.function(&params.name, given) => answer,
        };

        self.told(Some(id), answer);
    }

    /// Answers a request with what the host told, or with why it did not.
    fn told<T: Serialize, E: AsRef<str>>(&self, id: Option<i64>, told: Result<T, E>) {
        let Some(id) = id else {
            return;
        };

        match told {
            Ok(told) => self.outbox.result(id, &told),
            Err(error) => self.outbox.failure(id, jsonrpc::INTERNAL, error.as_ref()),
        }
    }

    /// Answers a request with why it is not done. A notification is not
    /// answered.
    fn refuse(&self, id: Option<i64>, code: i64, message: &str) {
        if let Some(id) = id {
            self.outbox.failure(id, code, message);
        }
    }

    /// Stops what a cancel names: a request answered in the background, or
    /// the run in progress, which a cancel that names no run means too.
    fn cancel(&self, cancel: &wire::Cancel) {
        if cancel.invoke != 0 {
            if let Some(call) = self.calls().get(&cancel.invoke) {
                call.cancel();
            }

            return;
        }

        if let Some(run) = self.find(cancel.run) {
            run.cancel().cancel();
        }
    }

    /// The run in progress, when it is the one whose request had `id`, or
    /// when `id` is zero, which names whichever is.
    fn find(&self, id: i64) -> Option<Arc<Run>> {
        self.running()
            .clone()
            .filter(|run| id == 0 || run.id() == id)
    }

    fn running(&self) -> MutexGuard<'_, Option<Arc<Run>>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn calls(&self) -> MutexGuard<'_, HashMap<i64, CancellationToken>> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A history as it travels: in events that name its session.
fn told(history: &wire::History) -> wire::HistoryResult<'_> {
    let session = history.session.as_deref();

    wire::HistoryResult {
        session,
        events: history
            .events
            .iter()
            .map(|past| past.event(session))
            .collect(),
    }
}

/// Where the lines for the front end are left. A task of its own writes
/// them, in the order they were left, so what reports a run never waits for
/// the front end to read.
#[derive(Clone)]
pub(crate) struct Outbox {
    lines: mpsc::UnboundedSender<Out>,
    /// Who else is told what happens.
    follower: Arc<OnceLock<Follower>>,
}

type Follower = Box<dyn Fn(&wire::Event<'_>) + Send + Sync>;

enum Out {
    Line(String),
    /// Nothing else is written. It is answered once all before it was.
    Close(oneshot::Sender<()>),
}

impl Outbox {
    pub fn result<T: Serialize>(&self, id: i64, result: &T) {
        self.line(jsonrpc::result(id, result));
    }

    pub fn failure(&self, id: i64, code: i64, message: &str) {
        self.line(jsonrpc::failure(id, code, message));
    }

    /// Tells an event to the front end, and to who else follows.
    pub fn event(&self, event: &wire::Event<'_>) {
        self.tell(event);
        self.line(jsonrpc::notification(wire::EVENT, event));
    }

    /// Tells who else follows what the front end knows by itself.
    pub fn tell(&self, event: &wire::Event<'_>) {
        if let Some(follower) = self.follower.get() {
            follower(event);
        }
    }

    pub fn line(&self, line: serde_json::Result<String>) {
        if let Ok(line) = line {
            let _ = self.lines.send(Out::Line(line));
        }
    }

    /// Waits until everything left so far is written, and closes the
    /// connection.
    async fn close(&self) {
        let (done, closed) = oneshot::channel();

        if self.lines.send(Out::Close(done)).is_ok() {
            let _ = closed.await;
        }
    }
}

/// Writes the lines left for the front end until the connection is closed.
async fn write<W: AsyncWrite + Unpin>(mut writer: W, mut lines: mpsc::UnboundedReceiver<Out>) {
    // A failed write means the front end is gone. The connection ends on
    // its own then, when nothing more can be read, and the rest is dropped.
    let mut gone = false;

    while let Some(out) = lines.recv().await {
        match out {
            Out::Line(line) if !gone => gone = put(&mut writer, &line).await.is_err(),
            Out::Line(_) => {}

            Out::Close(done) => {
                let _ = writer.shutdown().await;
                let _ = done.send(());

                return;
            }
        }
    }
}

async fn put<W: AsyncWrite + Unpin>(writer: &mut W, line: &str) -> std::io::Result<()> {
    writer.write_all(line.as_bytes()).await?;
    writer.write_all(b"\n").await?;

    writer.flush().await
}
