use std::io;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};

use crate::visit::Answer;

/// How long a request may take to arrive, and how large it can be. A
/// browser's fits well within both.
const PATIENCE: Duration = Duration::from_secs(10);
const LARGEST: u64 = 64 << 10;

const DONE: &str = "<!doctype html><meta charset=\"utf-8\"><title>Back to rumbo</title>\
    <body style=\"font:17px system-ui;max-width:32rem;margin:18vh auto\"><h1>Back to rumbo</h1>\
    <p>Go back to the terminal and press Enter, and rumbo finishes signing in. You can close \
    this tab.</p>";

const STRANGER: &str =
    "This is not the sign-in rumbo started. Go back to the browser tab that it opened.";

/// Waits on the loopback for the browser to come back from signing in. It
/// stops when it is dropped.
pub struct Listener {
    /// The address the browser comes back to.
    pub redirect: String,
    came: mpsc::Receiver<Answer>,
    serving: JoinHandle<()>,
}

impl Listener {
    /// Starts waiting at `path`, on a port the system chooses. Only an
    /// answer that carries `state` is taken.
    pub async fn start(path: &str, state: &str) -> io::Result<Self> {
        let socket = TcpListener::bind("127.0.0.1:0").await?;
        let host = socket.local_addr()?.to_string();
        let (back, came) = mpsc::channel(1);

        let expected = Expected {
            host: host.clone(),
            path: path.to_string(),
            state: state.to_string(),
            back,
        };

        Ok(Self {
            redirect: format!("http://{host}{path}"),
            came,
            serving: tokio::spawn(serve(socket, expected)),
        })
    }

    /// What the browser came back with, once it did.
    pub async fn came(&mut self) -> Option<Answer> {
        self.came.recv().await
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

/// What a request has to be for it to be the browser's.
#[derive(Clone)]
struct Expected {
    host: String,
    path: String,
    state: String,
    back: mpsc::Sender<Answer>,
}

async fn serve(socket: TcpListener, expected: Expected) {
    let mut answering = JoinSet::new();

    while let Ok((stream, _)) = socket.accept().await {
        let expected = expected.clone();

        // One that says nothing does not keep the browser waiting.
        answering.spawn(async move {
            let _ = tokio::time::timeout(PATIENCE, answer(stream, expected)).await;
        });

        while answering.try_join_next().is_some() {}
    }
}

/// Answers one request, the only one of its connection.
async fn answer(stream: TcpStream, expected: Expected) -> io::Result<()> {
    let mut stream = BufReader::new(stream);
    let (mut first, mut host) = (String::new(), String::new());
    let mut head = (&mut stream).take(LARGEST);

    head.read_line(&mut first).await?;

    loop {
        let mut line = String::new();

        if head.read_line(&mut line).await? == 0 || line.trim().is_empty() {
            break;
        }

        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("host")
        {
            host = value.trim().to_string();
        }
    }

    let (status, kind, page) = match expected.read(&first, &host) {
        Read::Nothing => ("404 Not Found", "text/plain", "There is nothing here."),
        // Something else on this machine cannot end the sign-in.
        Read::Stranger => ("400 Bad Request", "text/plain", STRANGER),
        Read::Back(answer) => {
            // The first one stands.
            let _ = expected.back.try_send(answer);

            ("200 OK", "text/html", DONE)
        }
    };

    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );

    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

enum Read {
    Nothing,
    Stranger,
    Back(Answer),
}

impl Expected {
    /// What a request is, by its first line and the host it names, which is
    /// not this one when a page elsewhere has the browser make it.
    fn read(&self, first: &str, host: &str) -> Read {
        let mut words = first.split_whitespace();

        let (Some("GET"), Some(target)) = (words.next(), words.next()) else {
            return Read::Nothing;
        };

        let (path, query) = target.split_once('?').unwrap_or((target, ""));

        if host != self.host || path != self.path {
            return Read::Nothing;
        }

        let answer = Answer::read(query);

        if answer.is_of(&self.state) {
            Read::Back(answer)
        } else {
            Read::Stranger
        }
    }
}
