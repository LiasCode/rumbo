use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rumbo_core::OnText;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_json::value::RawValue;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::provider::ProviderError;
use crate::wire::{self, Description, Incoming};

/// How long a provider gets to answer after a cancel or a shutdown.
pub(crate) const GRACE: Duration = Duration::from_secs(5);

/// What a provider said of itself when the connection opened.
pub(crate) struct Hello {
    pub name: String,
    /// The configuration in force: the one given, with the provider's own
    /// default for every field it was not given.
    pub config: Option<Value>,
    pub description: Description,
}

/// How a connection ended.
pub(crate) enum Ending {
    /// The provider was asked to shut down, and is on its way out.
    Shutdown,
    /// The provider stopped answering, or went away by itself.
    Lost,
}

/// The host's end of the protocol with one provider, over whatever carries
/// the lines. A task of its own reads and writes them, so a request that is
/// dropped is still cancelled as the protocol says, and its answer read,
/// with nobody waiting for it.
pub(crate) struct Connection {
    calls: mpsc::UnboundedSender<Call>,
    hello: Hello,
    over: Arc<AtomicBool>,
}

/// A request for the provider, and where what it says of it goes.
struct Call {
    method: &'static str,
    params: Box<RawValue>,
    replies: mpsc::UnboundedSender<Reply>,
}

enum Reply {
    /// Text the provider said while it worked.
    Text(String),
    /// The answer, after which nothing else comes.
    Done(Result<Box<RawValue>, ProviderError>),
}

impl Connection {
    /// Opens the connection: says hello to the provider that reads `writer`
    /// and writes `reader`, giving it `config`, and keeps what it answers.
    /// The handle ends when the connection does, and says how.
    pub async fn open<R, W>(
        reader: R,
        writer: W,
        config: Option<&Value>,
    ) -> Result<(Self, JoinHandle<Ending>), ProviderError>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let mut link = Link {
            lines: BufReader::new(reader).lines(),
            writer,
            last_id: 0,
        };

        let hello = link
            .greet(config)
            .await
            .map_err(|error| ProviderError::Failed(format!("initialize provider: {error}")))?;

        let (calls, waiting) = mpsc::unbounded_channel();
        let over = Arc::new(AtomicBool::new(false));
        let served = tokio::spawn(link.serve(waiting, over.clone()));

        Ok((Self { calls, hello, over }, served))
    }

    pub fn hello(&self) -> &Hello {
        &self.hello
    }

    /// Whether the connection ended, so nothing can be asked through it.
    pub fn is_over(&self) -> bool {
        self.over.load(Ordering::Acquire)
    }

    /// Sends a request and waits for its answer. `on_text` is told what the
    /// provider says meanwhile. Dropping the future cancels the request.
    pub async fn call<P, T>(
        &self,
        method: &'static str,
        params: &P,
        on_text: &mut OnText<'_>,
    ) -> Result<T, ProviderError>
    where
        P: Serialize,
        T: DeserializeOwned,
    {
        let params = serde_json::value::to_raw_value(params)
            .map_err(|error| ProviderError::Failed(error.to_string()))?;

        let (replies, mut answers) = mpsc::unbounded_channel();

        let call = Call {
            method,
            params,
            replies,
        };

        if self.calls.send(call).is_err() {
            return Err(gone());
        }

        loop {
            match answers.recv().await {
                Some(Reply::Text(text)) => on_text(&text),

                Some(Reply::Done(result)) => {
                    return serde_json::from_str(result?.get()).map_err(|error| {
                        ProviderError::Failed(format!(
                            "the provider's answer to {method} could not be read: {error}"
                        ))
                    });
                }

                None => return Err(gone()),
            }
        }
    }
}

/// A provider that is gone is replaced for the next request, so the same
/// request can succeed when it is sent again.
fn gone() -> ProviderError {
    ProviderError::Transient("the provider process exited".to_string())
}

/// The lines to and from a provider.
struct Link<R, W> {
    lines: Lines<BufReader<R>>,
    writer: W,
    /// The id of the last request sent. A provider answers one at a time.
    last_id: i64,
}

impl<R, W> Link<R, W>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    /// Performs the handshake that opens the connection.
    async fn greet(&mut self, config: Option<&Value>) -> Result<Hello, ProviderError> {
        let params = wire::InitializeParams {
            protocol: wire::VERSION,
            config,
        };

        let params = serde_json::value::to_raw_value(&params)
            .map_err(|error| ProviderError::Failed(error.to_string()))?;

        let (replies, mut answers) = mpsc::unbounded_channel();

        let _ = self
            .answer(Call {
                method: wire::INITIALIZE,
                params,
                replies,
            })
            .await;

        let answer = loop {
            match answers.try_recv() {
                Ok(Reply::Done(result)) => break result?,
                Ok(Reply::Text(_)) => {}
                Err(_) => return Err(gone()),
            }
        };

        let result: wire::InitializeResult =
            serde_json::from_str(answer.get()).map_err(|error| {
                ProviderError::Failed(format!("its answer could not be read: {error}"))
            })?;

        if result.protocol != wire::VERSION {
            return Err(ProviderError::Failed(format!(
                "provider {:?} speaks protocol {}, host speaks {}",
                result.name,
                result.protocol,
                wire::VERSION
            )));
        }

        Ok(Hello {
            name: result.name,
            config: result.config,
            description: result.description,
        })
    }

    /// Answers the calls one at a time until nobody is left to make them or
    /// the provider is gone.
    async fn serve(
        mut self,
        mut calls: mpsc::UnboundedReceiver<Call>,
        over: Arc<AtomicBool>,
    ) -> Ending {
        let ending = loop {
            tokio::select! {
                call = calls.recv() => {
                    let Some(call) = call else {
                        self.shutdown().await;

                        break Ending::Shutdown;
                    };

                    if self.answer(call).await.is_break() {
                        break Ending::Lost;
                    }
                }

                // Between requests a provider has nothing to say, so what it
                // writes is dropped. When it stops writing, it is gone.
                line = self.lines.next_line() => {
                    if !matches!(line, Ok(Some(_))) {
                        break Ending::Lost;
                    }
                }
            }
        };

        over.store(true, Ordering::Release);
        calls.close();

        // The calls that were waiting their turn are told, too.
        while let Some(call) = calls.recv().await {
            let _ = call.replies.send(Reply::Done(Err(gone())));
        }

        ending
    }

    /// Sends a call and reads until its answer, which it passes on. It
    /// breaks when the connection cannot go on.
    async fn answer(&mut self, call: Call) -> ControlFlow<()> {
        self.last_id += 1;

        let id = self.last_id;

        let done = |result| {
            let _ = call.replies.send(Reply::Done(result));
        };

        let request = match wire::request(id, call.method, &call.params) {
            Ok(request) => request,
            Err(error) => {
                done(Err(ProviderError::Failed(error.to_string())));

                return ControlFlow::Continue(());
            }
        };

        if let Err(error) = self.write(&request).await {
            done(Err(ProviderError::Transient(format!(
                "the provider process could not be reached: {error}"
            ))));

            return ControlFlow::Break(());
        }

        // Set once nobody waits for the answer: by when it has to come.
        let mut deadline = None;

        loop {
            tokio::select! {
                // The provider is asked to stop, and still has to answer, so
                // the next request finds the lines where it expects them.
                _ = call.replies.closed(), if deadline.is_none() => {
                    if let Ok(cancel) = wire::notification(wire::CANCEL, &wire::Cancel { id }) {
                        let _ = self.write(&cancel).await;
                    }

                    deadline = Some(Instant::now() + GRACE);
                }

                _ = expired(deadline) => return ControlFlow::Break(()),

                line = self.lines.next_line() => {
                    let Ok(Some(line)) = line else {
                        done(Err(gone()));

                        return ControlFlow::Break(());
                    };

                    // A line that is not a message is skipped, so a stray
                    // print does not break the connection.
                    let Ok(message) = serde_json::from_str::<Incoming>(&line) else {
                        continue;
                    };

                    match message.method.as_deref() {
                        Some(wire::DELTA) => {
                            if let Some(delta) = params::<wire::Delta>(&message) && delta.id == id {
                                let _ = call.replies.send(Reply::Text(delta.text));
                            }
                        }

                        // A question is for a person, whom this layer does
                        // not reach yet. It is declined, so the provider is
                        // not left waiting.
                        Some(wire::ASK) => self.decline(message.id).await,

                        Some(_) => {}

                        None if message.id == Some(id) => {
                            done(result(message));

                            return ControlFlow::Continue(());
                        }

                        None => {}
                    }
                }
            }
        }
    }

    async fn decline(&mut self, request: Option<i64>) {
        let Some(request) = request else {
            return;
        };

        let refusal = wire::refusal(
            request,
            wire::CODE_INVALID_PARAMS,
            "there is no one to ask: the question belongs to no function in progress",
        );

        if let Ok(refusal) = refusal {
            let _ = self.write(&refusal).await;
        }
    }

    /// Asks the provider to shut down, and waits a moment for its answer.
    async fn shutdown(&mut self) {
        self.last_id += 1;

        let id = self.last_id;

        let Ok(request) = wire::request(id, wire::SHUTDOWN, &wire::Empty {}) else {
            return;
        };

        if self.write(&request).await.is_err() {
            return;
        }

        let answered = async {
            while let Ok(Some(line)) = self.lines.next_line().await {
                let answer = serde_json::from_str::<Incoming>(&line);

                if answer.is_ok_and(|message| message.method.is_none() && message.id == Some(id)) {
                    break;
                }
            }
        };

        let _ = tokio::time::timeout(GRACE, answered).await;
    }

    async fn write(&mut self, line: &str) -> std::io::Result<()> {
        self.writer.write_all(line.as_bytes()).await?;
        self.writer.write_all(b"\n").await?;
        self.writer.flush().await
    }
}

/// Ends at the deadline, and never when there is none.
async fn expired(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

fn params<T: DeserializeOwned>(message: &Incoming) -> Option<T> {
    serde_json::from_str(message.params.as_ref()?.get()).ok()
}

/// What an answer says: its result, or why there is none.
fn result(message: Incoming) -> Result<Box<RawValue>, ProviderError> {
    let Some(failure) = message.error else {
        return Ok(message.result.unwrap_or_default());
    };

    Err(match failure.code {
        wire::CODE_TRANSIENT => ProviderError::Transient(failure.message),
        wire::CODE_OVERFLOW => ProviderError::Overflow(failure.message),
        _ => ProviderError::Failed(failure.message),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio::io::DuplexStream;

    use super::*;

    /// The provider's end of a connection, played by the test.
    struct Peer {
        lines: Lines<BufReader<DuplexStream>>,
        writer: DuplexStream,
    }

    impl Peer {
        /// The next message the host wrote.
        async fn read(&mut self) -> Value {
            let line = self.lines.next_line().await.unwrap();

            serde_json::from_str(&line.expect("the host closed the connection")).unwrap()
        }

        async fn send(&mut self, message: Value) {
            self.write(&message.to_string()).await;
        }

        async fn write(&mut self, line: &str) {
            self.writer.write_all(line.as_bytes()).await.unwrap();
            self.writer.write_all(b"\n").await.unwrap();
        }
    }

    type Opening = JoinHandle<Result<(Connection, JoinHandle<Ending>), ProviderError>>;

    /// A connection being opened with `config`, and the provider's end of
    /// it.
    fn opening(config: Option<Value>) -> (Opening, Peer) {
        let (writer, heard) = tokio::io::duplex(64 * 1024);
        let (said, reader) = tokio::io::duplex(64 * 1024);

        let opening =
            tokio::spawn(async move { Connection::open(reader, writer, config.as_ref()).await });

        let peer = Peer {
            lines: BufReader::new(heard).lines(),
            writer: said,
        };

        (opening, peer)
    }

    /// A connection that is open, and the provider's end of it.
    async fn open() -> (Arc<Connection>, JoinHandle<Ending>, Peer) {
        let (opening, mut peer) = opening(None);

        peer.read().await;
        peer.send(json!({"jsonrpc": "2.0", "id": 1, "result": {"protocol": 1, "name": "toy"}}))
            .await;

        let (connection, served) = opening.await.unwrap().unwrap();

        (Arc::new(connection), served, peer)
    }

    type Asking = JoinHandle<(Result<Value, ProviderError>, Vec<String>)>;

    /// A request in progress, which ends with its answer and what the
    /// provider said meanwhile.
    fn asking(connection: &Arc<Connection>) -> Asking {
        let connection = connection.clone();

        tokio::spawn(async move {
            let mut told = Vec::new();

            let answer = connection
                .call(
                    wire::COMPLETE,
                    &json!({"model": "any"}),
                    &mut |text: &str| told.push(text.to_string()),
                )
                .await;

            (answer, told)
        })
    }

    #[tokio::test]
    async fn opening_gives_the_configuration_and_keeps_what_the_provider_says() {
        let (opening, mut peer) = opening(Some(json!({"effort": "high"})));

        assert_eq!(
            peer.read().await,
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocol": 1, "config": {"effort": "high"}}})
        );

        peer.send(json!({"jsonrpc": "2.0", "id": 1, "result": {
            "protocol": 1,
            "name": "toy",
            "config": {"effort": "high", "base_url": "https://example"},
            "model": {"type": "string", "values": "models"},
            "options": [{"name": "effort", "type": "string", "enum": ["low", "high"], "default": "low"}],
            "functions": [{"name": "models", "lists": true}],
        }}))
        .await;

        let (connection, _served) = opening.await.unwrap().unwrap();
        let hello = connection.hello();

        assert_eq!(hello.name, "toy");
        assert_eq!(
            hello.config,
            Some(json!({"effort": "high", "base_url": "https://example"}))
        );
        assert_eq!(hello.description.model.as_ref().unwrap().values, "models");
        assert_eq!(hello.description.options[0].accepted, ["low", "high"]);
        assert_eq!(hello.description.options[0].default, Some(json!("low")));
        assert!(hello.description.functions[0].lists);
    }

    #[tokio::test]
    async fn a_provider_that_speaks_another_version_is_refused() {
        let (opening, mut peer) = opening(None);

        peer.read().await;
        peer.send(json!({"jsonrpc": "2.0", "id": 1, "result": {"protocol": 2, "name": "toy"}}))
            .await;

        let Err(error) = opening.await.unwrap() else {
            panic!("the connection opened");
        };

        assert_eq!(
            error,
            ProviderError::Failed(
                "initialize provider: provider \"toy\" speaks protocol 2, host speaks 1"
                    .to_string()
            )
        );
    }

    #[tokio::test]
    async fn a_request_is_told_what_the_provider_says_and_then_its_answer() {
        let (connection, _served, mut peer) = open().await;
        let asking = asking(&connection);

        assert_eq!(
            peer.read().await,
            json!({"jsonrpc": "2.0", "id": 2, "method": "complete", "params": {"model": "any"}})
        );

        peer.write("a stray print, which is not a message").await;
        peer.send(json!({"jsonrpc": "2.0", "method": "delta", "params": {"id": 2, "text": "Hel"}}))
            .await;
        peer.send(
            json!({"jsonrpc": "2.0", "method": "delta", "params": {"id": 9, "text": "not this"}}),
        )
        .await;
        peer.send(json!({"jsonrpc": "2.0", "method": "delta", "params": {"id": 2, "text": "lo"}}))
            .await;
        peer.send(json!({"jsonrpc": "2.0", "id": 2, "result": {"stop": "end"}}))
            .await;

        let (answer, told) = asking.await.unwrap();

        assert_eq!(answer, Ok(json!({"stop": "end"})));
        assert_eq!(told, ["Hel", "lo"]);
    }

    #[tokio::test]
    async fn a_failure_says_what_kind_it_is() {
        let (connection, _served, mut peer) = open().await;

        let kinds = [
            (1, ProviderError::Transient("busy".to_string())),
            (2, ProviderError::Overflow("busy".to_string())),
            (-32603, ProviderError::Failed("busy".to_string())),
        ];

        for (index, (code, kind)) in kinds.into_iter().enumerate() {
            let asking = asking(&connection);

            peer.read().await;
            peer.send(json!({"jsonrpc": "2.0", "id": index + 2, "error": {"code": code, "message": "busy"}}))
                .await;

            assert_eq!(asking.await.unwrap().0, Err(kind));
        }
    }

    #[tokio::test]
    async fn a_request_that_is_dropped_is_cancelled_and_the_next_one_goes_on() {
        let (connection, _served, mut peer) = open().await;
        let dropped = asking(&connection);

        peer.read().await;
        dropped.abort();

        assert_eq!(
            peer.read().await,
            json!({"jsonrpc": "2.0", "method": "cancel", "params": {"id": 2}})
        );

        // The provider still answers the request it was asked to stop.
        peer.send(
            json!({"jsonrpc": "2.0", "id": 2, "error": {"code": -32603, "message": "cancelled"}}),
        )
        .await;

        let asking = asking(&connection);

        assert_eq!(peer.read().await["id"], 3);

        peer.send(json!({"jsonrpc": "2.0", "id": 3, "result": "done"}))
            .await;

        assert_eq!(asking.await.unwrap().0, Ok(json!("done")));
        assert!(!connection.is_over());
    }

    #[tokio::test(start_paused = true)]
    async fn a_provider_that_does_not_answer_a_cancel_is_given_up() {
        let (connection, served, mut peer) = open().await;
        let dropped = asking(&connection);

        peer.read().await;
        dropped.abort();
        peer.read().await;

        let cancelled = Instant::now();

        assert!(matches!(served.await.unwrap(), Ending::Lost));
        assert_eq!(cancelled.elapsed(), GRACE);
        assert!(connection.is_over());

        assert_eq!(asking(&connection).await.unwrap().0, Err(gone()));
    }

    #[tokio::test]
    async fn a_provider_that_goes_away_fails_the_requests_for_a_passing_reason() {
        let (connection, served, mut peer) = open().await;
        let first = asking(&connection);
        let second = asking(&connection);

        peer.read().await;
        drop(peer);

        assert_eq!(first.await.unwrap().0, Err(gone()));
        assert_eq!(second.await.unwrap().0, Err(gone()));
        assert!(matches!(served.await.unwrap(), Ending::Lost));
    }

    #[tokio::test]
    async fn a_question_is_declined() {
        let (connection, _served, mut peer) = open().await;
        let asking = asking(&connection);

        peer.read().await;
        peer.send(json!({"jsonrpc": "2.0", "id": 7, "method": "ask", "params": {"id": 2, "text": "Code?"}}))
            .await;

        let declined = peer.read().await;

        assert_eq!(declined["id"], 7);
        assert_eq!(declined["error"]["code"], wire::CODE_INVALID_PARAMS);

        peer.send(json!({"jsonrpc": "2.0", "id": 2, "result": null}))
            .await;

        assert_eq!(asking.await.unwrap().0, Ok(Value::Null));
    }

    #[tokio::test]
    async fn a_connection_nobody_holds_asks_the_provider_to_shut_down() {
        let (connection, served, mut peer) = open().await;

        drop(connection);

        assert_eq!(
            peer.read().await,
            json!({"jsonrpc": "2.0", "id": 2, "method": "shutdown", "params": {}})
        );

        peer.send(json!({"jsonrpc": "2.0", "id": 2, "result": {}}))
            .await;

        assert!(matches!(served.await.unwrap(), Ending::Shutdown));
    }
}
