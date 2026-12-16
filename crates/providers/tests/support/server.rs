//! A server of models that answers as a test says.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// A request a server was sent.
#[derive(Debug, Clone)]
pub struct Sent {
    pub method: String,
    pub path: String,
    /// The headers, their names in lowercase.
    pub headers: HashMap<String, String>,
    /// The body as it came, and as JSON.
    pub written: String,
    pub body: Value,
}

impl Sent {
    /// The key it was sent with.
    pub fn key(&self) -> Option<&str> {
        self.headers.get("authorization").map(String::as_str)
    }
}

/// What a server answers.
#[derive(Clone)]
pub enum Reply {
    Whole(u16, String),
    Headers(u16, String, String),
    /// The start of an answer, and then the connection is closed.
    Cut(String),
    /// That it is at another address.
    Elsewhere(String),
    /// A whole answer, after a while.
    Late(String),
    /// Nothing, until whoever asked goes away.
    Never,
}

/// An answer of JSON.
pub fn answer(status: u16, body: Value) -> Reply {
    Reply::Whole(status, body.to_string())
}

/// An answer that comes as events, each in a line of its own.
pub fn events(events: &[Value]) -> Reply {
    Reply::Whole(200, written(events))
}

pub fn written(events: &[Value]) -> String {
    events
        .iter()
        .map(|event| {
            let kind = event["type"].as_str().unwrap_or("message");

            format!("event: {kind}\ndata: {event}\n\n")
        })
        .collect()
}

/// A server of models on this machine.
pub struct Server {
    pub address: String,
    sent: Arc<Mutex<Vec<Sent>>>,
    /// How many of those who asked went away before they were answered.
    left: Arc<Mutex<usize>>,
    serving: JoinHandle<()>,
}

impl Server {
    pub async fn start(answers: impl Fn(&Sent) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());

        let answers = Arc::new(answers);
        let sent: Arc<Mutex<Vec<Sent>>> = Arc::default();
        let left: Arc<Mutex<usize>> = Arc::default();

        let serving = tokio::spawn({
            let (sent, left) = (sent.clone(), left.clone());

            async move {
                loop {
                    let (stream, _) = listener.accept().await.unwrap();
                    let (answers, sent, left) = (answers.clone(), sent.clone(), left.clone());

                    tokio::spawn(async move {
                        let mut stream = BufReader::new(stream);

                        let Some(request) = read(&mut stream).await else {
                            return;
                        };

                        let reply = answers(&request);

                        sent.lock().unwrap().push(request);

                        if respond(&mut stream, reply).await {
                            *left.lock().unwrap() += 1;
                        }
                    });
                }
            }
        });

        Self {
            address,
            sent,
            left,
            serving,
        }
    }

    /// The requests it was sent, in order.
    pub fn sent(&self) -> Vec<Sent> {
        self.sent.lock().unwrap().clone()
    }

    /// The last request it was sent to `path`.
    pub fn last(&self, path: &str) -> Sent {
        let sent = self.sent();
        let found = sent.iter().rev().find(|sent| sent.path == path);

        found
            .unwrap_or_else(|| panic!("nothing came to {path}: {sent:?}"))
            .clone()
    }

    pub fn left(&self) -> usize {
        *self.left.lock().unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

async fn read(stream: &mut BufReader<TcpStream>) -> Option<Sent> {
    let mut first = String::new();

    stream.read_line(&mut first).await.ok()?;

    let mut words = first.split_whitespace();
    let (method, path) = (words.next()?.to_string(), words.next()?.to_string());
    let mut headers = HashMap::new();

    loop {
        let mut line = String::new();

        stream.read_line(&mut line).await.ok()?;

        let Some((name, value)) = line.trim_end().split_once(':') else {
            break;
        };

        headers.insert(name.to_lowercase(), value.trim().to_string());
    }

    let length = headers
        .get("content-length")
        .map_or(0, |length| length.parse().unwrap());

    let mut body = vec![0; length];

    stream.read_exact(&mut body).await.ok()?;

    let written = String::from_utf8(body).unwrap();

    Some(Sent {
        method,
        path,
        headers,
        body: serde_json::from_str(&written).unwrap_or_default(),
        written,
    })
}

/// Answers, and returns whether whoever asked left without the answer.
async fn respond(stream: &mut BufReader<TcpStream>, reply: Reply) -> bool {
    let mut more = String::new();

    let (status, body, length) = match reply {
        Reply::Whole(status, body) => {
            let length = body.len();

            (status, body, length)
        }

        Reply::Headers(status, headers, body) => {
            more = headers;
            let length = body.len();

            (status, body, length)
        }

        Reply::Cut(body) => {
            let length = body.len() + 1000;

            (200, body, length)
        }

        Reply::Elsewhere(address) => {
            more = format!("location: {address}\r\n");

            (302, String::new(), 0)
        }

        Reply::Late(body) => {
            tokio::time::sleep(Duration::from_millis(300)).await;

            let length = body.len();

            (200, body, length)
        }

        Reply::Never => {
            let mut more = [0];

            return matches!(stream.read(&mut more).await, Ok(0) | Err(_));
        }
    };

    let head = format!(
        "HTTP/1.1 {status} \r\ncontent-length: {length}\r\n{more}connection: close\r\n\r\n"
    );

    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body.as_bytes()).await;
    let _ = stream.shutdown().await;

    false
}
