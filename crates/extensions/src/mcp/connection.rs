use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use rumbo_serve::Failure;
use serde_json::{Value, json};

use super::{Config, Place, oauth::OAuth, remote::Remote, stdio::Stdio};

pub const GRACE: Duration = Duration::from_secs(3);

pub struct Connection {
    next: AtomicI64,
    transport: Transport,
}

enum Transport {
    Local(Stdio),
    Http(Box<Remote>),
}

impl Connection {
    pub fn start(place: &Place, command: &[String], config: &Config) -> Result<Self, Failure> {
        let transport = match (command.split_first(), config.url.is_empty()) {
            (None, true) => {
                return Err(Failure::new(
                    "no server: give its command after extend mcp or set url",
                ));
            }
            (Some(_), false) => {
                return Err(Failure::new(
                    "the server is given twice: as a command and as url; take one out",
                ));
            }
            (Some((program, args)), true) => {
                if !config.token_env.is_empty() || !config.client_id.is_empty() {
                    return Err(Failure::new(
                        "token_env and client_id are for a server reached at a url",
                    ));
                }
                Transport::Local(Stdio::start(program, args, place.diagnostics.clone())?)
            }
            (None, false) => Transport::Http(Box::new(Remote::new(place, config)?)),
        };
        Ok(Self {
            next: AtomicI64::new(1),
            transport,
        })
    }

    pub fn oauth(&self) -> Option<&OAuth> {
        match &self.transport {
            Transport::Local(_) => None,
            Transport::Http(remote) => remote.oauth.as_deref(),
        }
    }

    pub fn needs_login(&self) -> bool {
        self.oauth().is_some_and(OAuth::refused)
    }

    pub async fn request(self: &Arc<Self>, method: &str, params: Value) -> Result<Value, Failure> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let body = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        let mut cancel = Cancel {
            connection: self,
            id: Some(id),
        };
        let answer = match &self.transport {
            Transport::Local(local) => local.request(id, body).await,
            Transport::Http(remote) => remote.request(id, body).await,
        };
        cancel.id = None;

        let mut answer = answer?;
        if answer["id"] != id || answer.get("method").is_some() {
            return Err(Failure::new("the MCP server answered a different request"));
        }
        if let Some(error) = answer.get("error") {
            return Err(Failure::new(
                error["message"]
                    .as_str()
                    .unwrap_or("the MCP request failed"),
            ));
        }
        answer
            .get_mut("result")
            .map(Value::take)
            .ok_or_else(|| Failure::new("the MCP server gave no result"))
    }

    pub async fn initialized(&self, version: Option<&str>) -> Result<(), Failure> {
        let body = json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}});
        match &self.transport {
            Transport::Local(local) => local.notify(body),
            Transport::Http(remote) => remote.initialized(version, body).await,
        }
    }

    pub async fn over(&self) -> Failure {
        match &self.transport {
            Transport::Local(local) => local.over().await,
            Transport::Http(_) => std::future::pending().await,
        }
    }

    pub async fn close(&self) {
        match &self.transport {
            Transport::Local(local) => local.close().await,
            Transport::Http(remote) => remote.close().await,
        }
    }
}

/// The host cancels by dropping the future that waits for the answer.
struct Cancel<'a> {
    connection: &'a Arc<Connection>,
    id: Option<i64>,
}

impl Drop for Cancel<'_> {
    fn drop(&mut self) {
        let Some(id) = self.id else {
            return;
        };
        let body = json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": {"requestId": id, "reason": "the run was cancelled"},
        });

        match &self.connection.transport {
            Transport::Local(local) => local.cancel(id, body),
            Transport::Http(_) => {
                let connection = self.connection.clone();
                tokio::spawn(async move {
                    if let Transport::Http(remote) = &connection.transport {
                        let _ = tokio::time::timeout(GRACE, remote.post(body)).await;
                    }
                });
            }
        }
    }
}
