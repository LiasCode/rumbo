use std::collections::HashMap;
use std::io;
use std::panic;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rumbo_jsonrpc::{self as jsonrpc, Incoming};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

use crate::failure::Failure;
use crate::wire;

/// How long what is running gets to end by itself.
const MOMENT: Duration = Duration::from_secs(1);

/// What reads the host's messages and runs its requests. What every
/// protocol has is handled here: the answers to what a request asked,
/// `cancel`, and `shutdown`.
pub(crate) struct Server<R> {
    lines: Lines<BufReader<R>>,
    host: Host,
    tasks: JoinSet<i64>,
    /// What is running, by the id of its request. Dropping one's sender
    /// cancels it.
    running: HashMap<i64, oneshot::Sender<()>>,
}

/// A request of the host's that the protocol served answers.
pub(crate) struct Request {
    pub id: i64,
    pub method: String,
    params: Option<Box<RawValue>>,
}

impl Request {
    /// Its params, or why they are not what the method takes.
    pub fn params<T: DeserializeOwned>(&self) -> Result<T, Failure> {
        let written = self.params.as_ref().map_or("{}", |params| params.get());

        serde_json::from_str(written)
            .map_err(|error| Failure::coded(jsonrpc::INVALID_PARAMS, error.to_string()))
    }

    /// Why one that came before the program started is not answered.
    pub fn early(&self) -> Failure {
        Failure::new(format!("{} came before initialize", self.method))
    }

    /// Why a method nobody knows is not answered.
    pub fn unknown(&self) -> Failure {
        Failure::coded(
            jsonrpc::METHOD_NOT_FOUND,
            format!("unknown method: {}", self.method),
        )
    }
}

impl<R: AsyncRead + Unpin> Server<R> {
    /// What reads `reader`, and the lines it has for the host, which
    /// [`write`] writes.
    pub fn new(reader: R) -> (Self, mpsc::UnboundedReceiver<String>) {
        let (out, lines) = mpsc::unbounded_channel();

        let server = Self {
            lines: BufReader::new(reader).lines(),
            host: Host(Arc::new(Shared {
                out,
                asked: Mutex::default(),
                last: AtomicI64::new(0),
            })),
            tasks: JoinSet::new(),
            running: HashMap::new(),
        };

        (server, lines)
    }

    /// The next request for the protocol to answer, or nothing once the
    /// host says to shut down or closes the connection. What was running
    /// then is cancelled, and has ended.
    pub async fn next(&mut self) -> io::Result<Option<Request>> {
        loop {
            let line = tokio::select! {
                line = self.lines.next_line() => line,

                Some(ended) = self.tasks.join_next() => {
                    self.forget(ended);

                    continue;
                }
            };

            let line = match line {
                Ok(Some(line)) => line,

                ended => {
                    self.stop().await;

                    return ended.map(|_| None);
                }
            };

            let Some(message) = Incoming::parse(&line) else {
                continue;
            };

            let Some(method) = message.method.clone() else {
                self.host.answered(message);

                continue;
            };

            match (method.as_str(), message.id) {
                (wire::CANCEL, _) => {
                    if let Some(wire::Cancel { id }) = message.params() {
                        self.running.remove(&id);
                    }
                }

                (wire::SHUTDOWN, id) => {
                    if let Some(id) = id {
                        self.host.reply(id, Ok(wire::Empty {}));
                    }

                    self.stop().await;

                    return Ok(None);
                }

                (_, Some(id)) => {
                    return Ok(Some(Request {
                        id,
                        method,
                        params: message.params,
                    }));
                }

                // A notification this version does not know.
                (_, None) => {}
            }
        }
    }

    /// Answers the request `id`.
    pub fn reply<T: Serialize>(&self, id: i64, outcome: Result<T, Failure>) {
        self.host.reply(id, outcome);
    }

    /// Whoever waits for the request `id`.
    pub fn caller(&self, id: i64) -> Caller {
        Caller {
            host: self.host.clone(),
            id,
        }
    }

    /// Answers the request `id` with what `work` comes to, while the next
    /// ones are read. Cancelling it drops `work`.
    pub fn start<T: Serialize>(
        &mut self,
        id: i64,
        work: impl Future<Output = Result<T, Failure>> + Send + 'static,
    ) {
        let (running, cancelled) = oneshot::channel::<()>();
        let host = self.host.clone();

        self.running.insert(id, running);

        self.tasks.spawn(async move {
            tokio::select! {
                outcome = work => host.reply(id, outcome),
                _ = cancelled => host.reply(id, Err::<T, _>(Failure::new("cancelled"))),
            }

            id
        });
    }

    /// Waits a moment for what is running to end by itself, and cancels the
    /// rest.
    pub async fn finish(&mut self) {
        let ending = async {
            while let Some(ended) = self.tasks.join_next().await {
                self.forget(ended);
            }
        };

        let _ = tokio::time::timeout(MOMENT, ending).await;

        self.stop().await;
    }

    fn forget(&mut self, ended: Result<i64, tokio::task::JoinError>) {
        match ended {
            Ok(id) => {
                self.running.remove(&id);
            }

            // The host would wait for an answer that never comes, so the
            // whole program ends, which it does see.
            Err(error) if error.is_panic() => panic::resume_unwind(error.into_panic()),
            Err(_) => {}
        }
    }

    /// Cancels what is running, and waits for it to end.
    async fn stop(&mut self) {
        self.running.clear();

        while let Some(ended) = self.tasks.join_next().await {
            self.forget(ended);
        }
    }
}

/// Writes `lines` for the host until there are no more. A host that does
/// not read them has gone, which what reads it finds out.
pub(crate) async fn write<W: AsyncWrite + Unpin>(
    mut writer: W,
    mut lines: mpsc::UnboundedReceiver<String>,
) {
    while let Some(mut line) = lines.recv().await {
        line.push('\n');

        let written = async {
            writer.write_all(line.as_bytes()).await?;
            writer.flush().await
        };

        if written.await.is_err() {
            return;
        }
    }
}

/// What writes to the host, shared by the requests that are running.
#[derive(Clone)]
struct Host(Arc<Shared>);

struct Shared {
    out: mpsc::UnboundedSender<String>,
    /// The questions the host has not answered yet, by the id of their
    /// request.
    asked: Mutex<HashMap<i64, oneshot::Sender<Incoming>>>,
    /// The id of the last question.
    last: AtomicI64,
}

impl Host {
    fn reply<T: Serialize>(&self, id: i64, outcome: Result<T, Failure>) {
        let line = match outcome {
            Ok(result) => jsonrpc::result(id, &result),
            Err(failure) => jsonrpc::failure(id, failure.code, &failure.message),
        };

        self.send(
            line.or_else(|error| jsonrpc::failure(id, jsonrpc::INTERNAL, &error.to_string())),
        );
    }

    fn send(&self, line: serde_json::Result<String>) {
        // Nobody takes a line once the host has gone.
        if let Ok(line) = line {
            let _ = self.0.out.send(line);
        }
    }

    /// Sends the host a request of the program's own, and waits for what
    /// it answers.
    async fn request<P: Serialize, T: DeserializeOwned>(
        &self,
        method: &str,
        params: &P,
    ) -> Result<T, Failure> {
        let (answer, answered) = oneshot::channel();
        let id = self.0.last.fetch_add(1, Ordering::Relaxed) + 1;

        self.asked().insert(id, answer);
        self.send(jsonrpc::request(id, method, params));

        let message = answered
            .await
            .map_err(|_| Failure::new("the host has gone"))?;

        if let Some(error) = message.error {
            return Err(Failure::coded(error.code, error.message));
        }

        let result = message
            .result
            .as_ref()
            .map_or("null", |result| result.get());

        serde_json::from_str(result)
            .map_err(|error| Failure::new(format!("the host's answer to {method}: {error}")))
    }

    /// Gives the host's answer to the question it belongs to.
    fn answered(&self, message: Incoming) {
        let waiting = message.id.and_then(|id| self.asked().remove(&id));

        if let Some(waiting) = waiting {
            // One that was cancelled meanwhile does not wait any more.
            let _ = waiting.send(message);
        }
    }

    fn asked(&self) -> std::sync::MutexGuard<'_, HashMap<i64, oneshot::Sender<Incoming>>> {
        self.0.asked.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Whoever waits for a request: what is said while it runs reaches the
/// person, and so does what is asked.
#[derive(Clone)]
pub struct Caller {
    host: Host,
    id: i64,
}

impl Caller {
    /// Says a piece of the answer as it comes or, in a function, something
    /// to the person.
    pub fn say(&self, text: &str) {
        let delta = wire::Delta { id: self.id, text };

        self.host.send(jsonrpc::notification(wire::DELTA, &delta));
    }

    /// Says a piece of what the model thinks on the way to its answer, or of
    /// what is done for it where it runs. A provider ends each thought with
    /// the end of a line.
    pub fn think(&self, text: &str) {
        let delta = wire::Delta { id: self.id, text };

        self.host.send(jsonrpc::notification(wire::THOUGHT, &delta));
    }

    /// Asks the person a question, which only a function can. A `secret`
    /// answer is not shown while it is typed, nor recorded anywhere.
    pub async fn ask(&self, question: &str, secret: bool) -> Result<String, Failure> {
        let ask = wire::Ask {
            id: self.id,
            text: question,
            secret,
        };

        let answer: wire::Answered = self.host.request(wire::ASK, &ask).await?;

        Ok(answer.text)
    }

    /// Tells the host that what the extension declared is no longer so: it
    /// starts it again before the next run, to hear what it declares then.
    pub fn changed(&self) {
        self.host
            .send(jsonrpc::notification(wire::CHANGED, &wire::Empty {}));
    }
}
