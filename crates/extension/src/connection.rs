use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Poll;
use std::time::Duration;

use rumbo_core::{CancellationToken, ToolDef};
use rumbo_jsonrpc::{self as jsonrpc, Failure, Incoming};
use rumbo_provider::Function;
use serde::Serialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use serde_json::Value;
use serde_json::value::{RawValue, to_raw_value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::host::{Host, Nothing, failure};
use crate::wire::{self, VERSION};

/// How long an extension gets to answer a shutdown, and then to exit.
pub(crate) const GRACE: Duration = Duration::from_secs(5);

/// How many events wait for an extension that is slow to read them. What
/// comes after is dropped, so a run never waits for who listens to it.
const EVENTS: usize = 1024;

/// Why an extension did not do what it was asked, in words for whoever
/// asked: the model for a tool, and the person for the rest.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ExtensionError(pub(crate) String);

/// What an extension said of itself when the connection opened.
#[derive(Debug, Clone, Default)]
pub(crate) struct Hello {
    pub tools: Vec<ToolDef>,
    pub sections: Vec<String>,
    pub events: Vec<String>,
    pub functions: Vec<Function>,
}

/// The host's end of the protocol with one extension, over whatever carries
/// the lines. Requests can be in progress at once, and each is matched with
/// what the extension says of it by its id.
pub(crate) struct Connection {
    shared: Arc<Shared>,
    hello: Hello,
}

/// What the requests and the tasks that read and write the lines share.
struct Shared {
    lines: mpsc::UnboundedSender<String>,
    events: mpsc::Sender<String>,
    state: Mutex<State>,
    /// Set once the extension said that what it declared has changed.
    stale: AtomicBool,
    /// Cancelled when nothing more can be asked of the extension.
    over: CancellationToken,
}

#[derive(Default)]
struct State {
    last_id: i64,
    /// Where what the extension says of each request in progress goes.
    open: HashMap<i64, mpsc::UnboundedSender<Reply>>,
}

/// What an extension says of a request it is working on.
enum Reply {
    Said(String),
    Asked(Asked),
    /// The answer, after which nothing else comes.
    Done(Result<Box<RawValue>, Failure>),
}

/// A request the extension makes of the host while it works on one.
struct Asked {
    id: i64,
    wanted: Wanted,
}

enum Wanted {
    Answer(wire::Ask),
    Call(wire::OwnCall),
}

impl Wanted {
    /// What a request wants, with the request of the host's it is made in,
    /// or why it cannot be answered.
    fn of(method: &str, message: &Incoming) -> Result<(i64, Self), Failure> {
        let unreadable = |what: &str| failure(jsonrpc::INVALID_PARAMS, what);

        let wanted = match method {
            wire::ASK => message
                .params()
                .map(Self::Answer)
                .ok_or_else(|| unreadable("ask needs the id of what it is asked in, and a text"))?,

            wire::CALL => message.params().map(Self::Call).ok_or_else(|| {
                unreadable("call needs the id of the call it is made in, and the name of a tool")
            })?,

            _ => {
                return Err(failure(
                    jsonrpc::METHOD_NOT_FOUND,
                    format!("rumbo does not offer {method} to an extension"),
                ));
            }
        };

        let within = match &wanted {
            Self::Answer(ask) => ask.id,
            Self::Call(call) => call.id,
        };

        Ok((within, wanted))
    }
}

impl Connection {
    /// Opens the connection with the extension registered as `name`, which
    /// reads `writer` and writes `reader`: gives it its configuration, and
    /// keeps what it declares.
    pub async fn open<R, W>(
        reader: R,
        writer: W,
        name: &str,
        config: Option<&Value>,
    ) -> Result<Self, ExtensionError>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (lines, written) = mpsc::unbounded_channel();
        let (events, happened) = mpsc::channel(EVENTS);

        let shared = Arc::new(Shared {
            lines,
            events,
            state: Mutex::default(),
            stale: AtomicBool::new(false),
            over: CancellationToken::new(),
        });

        tokio::spawn(read(reader, shared.clone()));
        tokio::spawn(write(writer, written, happened, shared.over.clone()));

        let mut connection = Self {
            shared,
            hello: Hello::default(),
        };

        match connection.greet(name, config).await {
            Ok(hello) => connection.hello = hello,
            Err(error) => {
                connection.shared.over.cancel();

                return Err(ExtensionError(format!("initialize extension: {error}")));
            }
        }

        Ok(connection)
    }

    /// Performs the handshake that opens the connection.
    async fn greet(&self, name: &str, config: Option<&Value>) -> Result<Hello, ExtensionError> {
        let params = wire::Initialize {
            protocol: VERSION,
            name,
            config,
        };

        let said: wire::Initialized = self.request(wire::INITIALIZE, &params, &Nothing).await?;

        if said.protocol != VERSION {
            return Err(ExtensionError(format!(
                "extension {:?} speaks protocol {}, host speaks {VERSION}",
                said.name, said.protocol
            )));
        }

        let tools = said.tools.unwrap_or_default();

        Ok(Hello {
            tools: tools.into_iter().map(ToolDef::from).collect(),
            sections: said.sections.unwrap_or_default(),
            events: said.events.unwrap_or_default(),
            functions: said.functions.unwrap_or_default(),
        })
    }

    pub fn hello(&self) -> &Hello {
        &self.hello
    }

    /// Whether the extension said that what it declared has changed, so it
    /// has to be started again to hear what it declares now.
    pub fn is_stale(&self) -> bool {
        self.shared.stale.load(Ordering::Acquire)
    }

    /// Is cancelled when nothing more can be asked through the connection.
    pub fn over(&self) -> &CancellationToken {
        &self.shared.over
    }

    /// Tells the extension an event, when it asked for those of its `kind`.
    /// It never waits: an extension that is too slow to read misses it.
    pub fn tell(&self, kind: &str, event: &impl Serialize) {
        if !self.hello.events.iter().any(|asked| asked == kind) {
            return;
        }

        if let Ok(line) = jsonrpc::notification(wire::EVENT, event) {
            let _ = self.shared.events.try_send(line);
        }
    }

    /// Sends a request and waits for its answer, with `host` doing what the
    /// extension asks meanwhile. Dropping the future cancels the request.
    pub async fn request<P, T>(
        &self,
        method: &str,
        params: &P,
        host: &dyn Host,
    ) -> Result<T, ExtensionError>
    where
        P: Serialize,
        T: DeserializeOwned,
    {
        let mut open = self.shared.open();

        self.shared.line(jsonrpc::request(open.id, method, params));

        // What the extension asks for can take as long as a person does, and
        // several can be asked at once.
        let mut working: Vec<Working<'_>> = Vec::new();

        loop {
            tokio::select! {
                // What arrived before the connection ended still counts.
                biased;

                Some(reply) = open.replies.recv() => match reply {
                    Reply::Said(text) => host.say(&text),

                    Reply::Asked(asked) => {
                        open.asked.push(asked.id);
                        working.push(Box::pin(serve(host, asked)));
                    }

                    Reply::Done(result) => {
                        open.answered = true;

                        let result = result.map_err(|failure| ExtensionError(failure.message))?;

                        return serde_json::from_str(result.get()).map_err(|error| {
                            ExtensionError(format!(
                                "the extension's answer to {method} could not be read: {error}"
                            ))
                        });
                    }
                },

                (id, answer) = next(&mut working) => {
                    open.asked.retain(|asked| *asked != id);
                    self.shared.answer(id, answer);
                }

                _ = self.shared.over.cancelled() => {
                    open.answered = true;

                    return Err(ExtensionError("the extension process exited".to_string()));
                }
            }
        }
    }

    /// Asks the extension to shut down, waits a moment for its answer, and
    /// ends the connection.
    pub async fn shutdown(&self) {
        let asking = self.request::<_, IgnoredAny>(wire::SHUTDOWN, &wire::Empty {}, &Nothing);
        let _ = tokio::time::timeout(GRACE, asking).await;

        self.shared.over.cancel();
    }
}

impl Shared {
    /// Opens a request, with an id of its own.
    fn open(&self) -> Open<'_> {
        let (said, replies) = mpsc::unbounded_channel();
        let mut state = self.state();

        state.last_id += 1;

        let id = state.last_id;

        state.open.insert(id, said);

        Open {
            shared: self,
            id,
            replies,
            asked: Vec::new(),
            answered: false,
        }
    }

    /// Passes what the extension says of the request `id` on to whoever
    /// waits for it, or gives it back when nobody does.
    fn pass(&self, id: i64, reply: Reply) -> Result<(), Reply> {
        match self.state().open.get(&id) {
            Some(waiting) => waiting.send(reply).map_err(|unsent| unsent.0),
            None => Err(reply),
        }
    }

    /// Takes one message of the extension.
    fn take(&self, message: Incoming) {
        match (message.method.as_deref(), message.id) {
            (Some(method), Some(id)) => {
                let refused = match Wanted::of(method, &message) {
                    Ok((within, wanted)) => {
                        let asked = Reply::Asked(Asked { id, wanted });

                        match self.pass(within, asked) {
                            Ok(()) => return,
                            Err(_) => failure(
                                jsonrpc::INVALID_PARAMS,
                                format!(
                                    "{method} belongs to nothing in progress: give the id of the \
                                     call or the function it is made in"
                                ),
                            ),
                        }
                    }
                    Err(failure) => failure,
                };

                self.answer(id, Err(refused));
            }

            (Some(wire::DELTA), None) => {
                if let Some(delta) = message.params::<wire::Delta>() {
                    let _ = self.pass(delta.id, Reply::Said(delta.text));
                }
            }

            (Some(wire::CHANGED), None) => self.stale.store(true, Ordering::Release),

            (None, Some(id)) => {
                let result = match message.error {
                    Some(failure) => Err(failure),
                    None => Ok(message.result.unwrap_or_default()),
                };

                let _ = self.pass(id, Reply::Done(result));
            }

            // One it is not known to send is ignored.
            (_, None) => {}
        }
    }

    /// Answers a request of the extension.
    fn answer(&self, id: i64, answer: Result<Box<RawValue>, Failure>) {
        self.line(match answer {
            Ok(result) => jsonrpc::result(id, &result),
            Err(failure) => jsonrpc::failure(id, failure.code, &failure.message),
        });
    }

    fn line(&self, line: serde_json::Result<String>) {
        if let Ok(line) = line {
            let _ = self.lines.send(line);
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A request in progress. One that is dropped without its answer is
/// cancelled, and whatever the extension answers later is dropped.
struct Open<'a> {
    shared: &'a Shared,
    id: i64,
    replies: mpsc::UnboundedReceiver<Reply>,
    /// What the extension asked while it works and was not answered yet.
    asked: Vec<i64>,
    answered: bool,
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.shared.state().open.remove(&self.id);

        if !self.answered {
            let cancel = jsonrpc::notification(wire::CANCEL, &wire::Cancel { id: self.id });

            self.shared.line(cancel);
        }

        // What it asked ends with the request, also what nobody looked at,
        // so the extension is not left waiting.
        while let Ok(reply) = self.replies.try_recv() {
            if let Reply::Asked(asked) = reply {
                self.asked.push(asked.id);
            }
        }

        for asked in self.asked.drain(..) {
            let over = failure(jsonrpc::INTERNAL, "cancelled");

            self.shared.answer(asked, Err(over));
        }
    }
}

/// What answers a request of the extension, and the id of that request.
type Working<'a> = Pin<Box<dyn Future<Output = (i64, Result<Box<RawValue>, Failure>)> + Send + 'a>>;

/// Ends with the next of `working` that does, and never when there is none.
async fn next(working: &mut Vec<Working<'_>>) -> (i64, Result<Box<RawValue>, Failure>) {
    std::future::poll_fn(|context| {
        for index in 0..working.len() {
            if let Poll::Ready(answer) = working[index].as_mut().poll(context) {
                drop(working.swap_remove(index));

                return Poll::Ready(answer);
            }
        }

        Poll::Pending
    })
    .await
}

/// Does what the extension asks of the host.
async fn serve(host: &dyn Host, asked: Asked) -> (i64, Result<Box<RawValue>, Failure>) {
    let result = match asked.wanted {
        Wanted::Answer(ask) => host
            .ask(&ask.text, ask.secret)
            .await
            .and_then(|text| written(&wire::Answered { text })),

        Wanted::Call(call) => host
            .call(&call.name, call.args.as_deref())
            .await
            .and_then(|called| written(&called)),
    };

    (asked.id, result)
}

fn written<T: Serialize>(result: &T) -> Result<Box<RawValue>, Failure> {
    to_raw_value(result).map_err(|error| failure(jsonrpc::INTERNAL, error.to_string()))
}

/// Takes what the extension writes, until it stops. A line that is not a
/// message is skipped, so a stray print does not break the connection.
async fn read(reader: impl AsyncRead + Unpin, shared: Arc<Shared>) {
    let mut lines = BufReader::new(reader).lines();

    let reading = async {
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(message) = Incoming::parse(&line) {
                shared.take(message);
            }
        }
    };

    tokio::select! {
        _ = reading => shared.over.cancel(),
        _ = shared.over.cancelled() => {}
    }
}

/// Writes the lines left for the extension, until the connection is over,
/// which closes what carries them. The events that happened before a line
/// was left are written before it, so the last of them reach an extension
/// before it is asked to shut down.
async fn write(
    mut writer: impl AsyncWrite + Unpin,
    mut lines: mpsc::UnboundedReceiver<String>,
    mut events: mpsc::Receiver<String>,
    over: CancellationToken,
) {
    let writing = async {
        loop {
            let line = tokio::select! {
                biased;
                Some(event) = events.recv() => event,
                Some(line) = lines.recv() => line,
                else => return,
            };

            if put(&mut writer, line).await.is_err() {
                return;
            }
        }
    };

    tokio::select! {
        _ = writing => over.cancel(),
        _ = over.cancelled() => {}
    }
}

async fn put(writer: &mut (impl AsyncWrite + Unpin), mut line: String) -> std::io::Result<()> {
    line.push('\n');

    writer.write_all(line.as_bytes()).await?;
    writer.flush().await
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use serde_json::json;
    use tokio::io::{DuplexStream, Lines};

    use super::*;

    /// An extension by hand, at the other end of a connection.
    struct Peer {
        lines: Lines<BufReader<DuplexStream>>,
        writer: DuplexStream,
    }

    impl Peer {
        async fn send(&mut self, message: Value) {
            put(&mut self.writer, message.to_string()).await.unwrap();
        }

        async fn next(&mut self) -> Value {
            let line = tokio::time::timeout(GRACE, self.lines.next_line());
            let line = line.await.expect("the host said nothing").unwrap().unwrap();

            serde_json::from_str(&line).unwrap()
        }
    }

    async fn opened() -> (Connection, Peer) {
        let (to_host, host_reads) = tokio::io::duplex(1 << 12);
        let (host_writes, from_host) = tokio::io::duplex(1 << 12);

        let mut peer = Peer {
            lines: BufReader::new(from_host).lines(),
            writer: to_host,
        };

        let answering = async {
            let hello = peer.next().await;

            assert_eq!(hello["params"], json!({"protocol": 1, "name": "notes"}));

            peer.send(json!({"id": hello["id"], "result": {"protocol": 1}}))
                .await;
        };

        let (connection, ()) = tokio::join!(
            Connection::open(host_reads, host_writes, "notes", None),
            answering
        );

        (connection.unwrap(), peer)
    }

    /// Someone who takes for ever to answer.
    struct Slow;

    #[async_trait]
    impl Host for Slow {
        async fn ask(&self, _question: &str, _secret: bool) -> Result<String, Failure> {
            std::future::pending().await
        }
    }

    #[tokio::test]
    async fn what_is_asked_outside_of_a_request_is_refused() {
        let (_connection, mut peer) = opened().await;

        peer.send(json!({"id": 1, "method": "ask", "params": {"id": 9, "text": "?"}}))
            .await;

        let refused = peer.next().await;

        assert_eq!(refused["id"], 1);
        assert_eq!(refused["error"]["code"], jsonrpc::INVALID_PARAMS);

        assert_eq!(
            refused["error"]["message"],
            "ask belongs to nothing in progress: give the id of the call or the function it is \
             made in"
        );

        peer.send(json!({"id": 2, "method": "call", "params": {}}))
            .await;

        assert_eq!(
            peer.next().await["error"]["message"],
            "call needs the id of the call it is made in, and the name of a tool"
        );

        peer.send(json!({"id": 3, "method": "dance"})).await;

        assert_eq!(
            peer.next().await["error"]["code"],
            jsonrpc::METHOD_NOT_FOUND
        );
    }

    #[tokio::test]
    async fn a_request_that_is_given_up_takes_back_what_was_asked_in_it() {
        let (connection, mut peer) = opened().await;

        {
            let asking = connection.request::<_, Value>(wire::INVOKE, &wire::Empty {}, &Slow);

            let until_asked = async {
                let id = peer.next().await["id"].clone();

                peer.send(json!({"id": 1, "method": "ask", "params": {"id": id, "text": "?"}}))
                    .await;

                tokio::time::sleep(Duration::from_millis(50)).await;

                id
            };

            let id = tokio::select! {
                _ = asking => panic!("nobody answered it"),
                id = until_asked => id,
            };

            assert_eq!(id, 2);
        }

        let cancelled = peer.next().await;

        assert_eq!(cancelled["method"], "cancel");
        assert_eq!(cancelled["params"], json!({"id": 2}));

        let answered = peer.next().await;

        assert_eq!(answered["id"], 1);
        assert_eq!(answered["error"]["message"], "cancelled");
    }

    #[tokio::test]
    async fn an_extension_that_goes_away_fails_what_is_in_progress() {
        let (connection, mut peer) = opened().await;

        let going = async {
            peer.next().await;
            drop(peer);
        };

        let (answer, ()) = tokio::join!(
            connection.request::<_, Value>(wire::INVOKE, &wire::Empty {}, &Nothing),
            going
        );

        assert_eq!(
            answer.unwrap_err().to_string(),
            "the extension process exited"
        );
        assert!(connection.over().is_cancelled());
    }
}
