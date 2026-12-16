use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rumbo_procgroup::{Diagnostics, Piped, piped};
use rumbo_serve::Failure;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch};

use super::connection::GRACE;

type Waiting = Arc<Mutex<HashMap<i64, oneshot::Sender<Value>>>>;

pub struct Stdio {
    outgoing: mpsc::UnboundedSender<Option<Value>>,
    waiting: Waiting,
    ended: watch::Receiver<bool>,
    pid: u32,
}

fn lost() -> Failure {
    Failure::new("the MCP server stopped answering")
}

impl Stdio {
    pub fn start(
        program: &str,
        args: &[String],
        diagnostics: Diagnostics,
    ) -> Result<Self, Failure> {
        let Piped {
            mut child,
            pid,
            mut stdin,
            stdout,
        } = piped(program, args, diagnostics)?;
        let (outgoing, mut messages) = mpsc::unbounded_channel::<Option<Value>>();
        let (done, ended) = watch::channel(false);
        let waiting = Waiting::default();
        let replies = waiting.clone();
        let sender = outgoing.downgrade();

        // A single writer keeps concurrent calls and replies on separate lines.
        tokio::spawn(async move {
            let write = async move {
                while let Some(Some(message)) = messages.recv().await {
                    stdin.write_all(format!("{message}\n").as_bytes()).await?;
                }
                Ok::<_, std::io::Error>(())
            };
            let read = async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let Ok(message) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    let Some(id) = message.get("id") else {
                        continue;
                    };
                    if let Some(method) = message["method"].as_str() {
                        let answer = match method {
                            "ping" => json!({"jsonrpc":"2.0","id":id,"result":{}}),
                            _ => {
                                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"method not found"}})
                            }
                        };
                        if let Some(sender) = sender.upgrade() {
                            let _ = sender.send(Some(answer));
                        }
                    } else if let Some(id) = id.as_i64()
                        && let Some(reply) = replies.lock().unwrap().remove(&id)
                    {
                        let _ = reply.send(message);
                    }
                }
            };
            tokio::select! { _ = read => {}, _ = write => {} }

            if tokio::time::timeout(GRACE, child.wait()).await.is_err() {
                rumbo_procgroup::kill(pid);
                let _ = child.kill().await;
            }
            done.send_replace(true);
        });
        Ok(Self {
            outgoing,
            waiting,
            ended,
            pid,
        })
    }

    pub fn notify(&self, body: Value) -> Result<(), Failure> {
        self.outgoing.send(Some(body)).map_err(|_| lost())
    }

    pub async fn request(&self, id: i64, body: Value) -> Result<Value, Failure> {
        let (send, reply) = oneshot::channel();
        self.waiting.lock().unwrap().insert(id, send);
        self.notify(body)?;
        tokio::select! {
            biased;
            answer = reply => answer.map_err(|_| lost()),
            error = self.over() => Err(error),
        }
    }

    pub fn cancel(&self, id: i64, body: Value) {
        self.waiting.lock().unwrap().remove(&id);
        let _ = self.notify(body);
    }

    pub async fn over(&self) -> Failure {
        let _ = self.ended.clone().wait_for(|ended| *ended).await;
        lost()
    }

    pub async fn close(&self) {
        let _ = self.outgoing.send(None);
        self.over().await;
    }
}

impl Drop for Stdio {
    fn drop(&mut self) {
        if !*self.ended.borrow() {
            rumbo_procgroup::kill(self.pid);
        }
    }
}
