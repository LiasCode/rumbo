use std::sync::{Arc, Mutex, OnceLock};

use reqwest::{Client, RequestBuilder, Response, StatusCode, header, redirect::Policy};
use rumbo_http::{self as http, Events};
use rumbo_serve::Failure;
use serde_json::Value;
use url::Url;

use super::{
    Config, Place,
    connection::GRACE,
    oauth::{OAuth, safe},
};

const SESSION: &str = "mcp-session-id";
const VERSION: &str = "mcp-protocol-version";

pub struct Remote {
    client: Client,
    url: Url,
    session: Mutex<Option<header::HeaderValue>>,
    version: OnceLock<String>,
    fixed: Option<String>,
    pub oauth: Option<Arc<OAuth>>,
}

impl Remote {
    pub fn new(place: &Place, config: &Config) -> Result<Self, Failure> {
        let url = Url::parse(&config.url).map_err(|_| Failure::new("invalid MCP server url"))?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(Failure::new(
                "use an HTTP or HTTPS url without credentials or a fragment",
            ));
        }
        let client = http::client(Policy::none())?;
        let (fixed, oauth) = if config.token_env.is_empty() {
            (None, Some(Arc::new(OAuth::new(place, config)?)))
        } else {
            if !config.client_id.is_empty() {
                return Err(Failure::new(
                    "token_env and client_id cannot be used together",
                ));
            }
            safe(&url)?;
            let token = (place.environment)(&config.token_env)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    Failure::new(format!(
                        "token_env names {}, which is not set in the environment",
                        config.token_env
                    ))
                })?;
            (Some(token), None)
        };
        Ok(Self {
            client,
            url,
            session: Mutex::default(),
            version: OnceLock::new(),
            fixed,
            oauth,
        })
    }

    fn identify(&self, mut request: RequestBuilder, token: Option<&str>) -> RequestBuilder {
        if let Some(session) = self.session.lock().unwrap().as_ref() {
            request = request.header(SESSION, session);
        }
        if let Some(version) = self.version.get() {
            request = request.header(VERSION, version);
        }
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        request
    }

    async fn token(&self) -> Result<Option<String>, Failure> {
        match &self.oauth {
            Some(auth) => auth.token().await,
            None => Ok(self.fixed.clone()),
        }
    }

    pub async fn post(&self, body: Value) -> Result<Response, Failure> {
        let mut token = self.token().await?;
        let bytes = http::written(&body)?;
        let mut retried = false;
        loop {
            let request = self
                .client
                .post(self.url.clone())
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .body(bytes.clone());
            let response = self
                .identify(request, token.as_deref())
                .send()
                .await
                .map_err(|error| Failure::new(http::words(&error.without_url())))?;
            let status = response.status();
            if status.is_success() {
                if let Some(session) = response.headers().get(SESSION) {
                    *self.session.lock().unwrap() = Some(session.clone());
                }
                return Ok(response);
            }
            if status != StatusCode::UNAUTHORIZED {
                return Err(Failure::new(format!("the MCP server answered {status}")));
            }
            let Some(auth) = &self.oauth else {
                return Err(Failure::new(
                    "the MCP server did not take the token from token_env",
                ));
            };
            if !retried && let Some(stale) = token.take() {
                retried = true;
                token = auth.renew(stale).await?;
                if token.is_some() {
                    continue;
                }
            }
            auth.require_login(response.headers());
            return Err(Failure::new("the MCP server requires a sign-in"));
        }
    }

    pub async fn initialized(&self, version: Option<&str>, body: Value) -> Result<(), Failure> {
        if let Some(version) = version {
            let _ = self.version.set(version.to_string());
        }
        tokio::time::timeout(GRACE, self.post(body))
            .await
            .map_err(|_| Failure::new("the MCP server did not accept initialization in time"))??;
        Ok(())
    }

    pub async fn request(&self, id: i64, body: Value) -> Result<Value, Failure> {
        let response = self.post(body).await?;
        let stream = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.starts_with("text/event-stream"));
        if !stream {
            return http::read(response).await;
        }

        // An event can span several data lines. Progress and other messages
        // are not the reply, even when they mention this request.
        let mut events = Events::new(response);
        let mut data = String::new();
        loop {
            let line = events.line().await?;
            match line.as_deref() {
                Some("") | None => {
                    if let Ok(message) = serde_json::from_str::<Value>(&data)
                        && message.get("method").is_none()
                        && message["id"] == id
                    {
                        return Ok(message);
                    }
                    data.clear();
                    if line.is_none() {
                        return Err(Failure::new(
                            "the MCP server closed the stream before it answered",
                        ));
                    }
                }
                Some(line) => {
                    if let Some(value) = line.strip_prefix("data:") {
                        data.push_str(value);
                        data.push('\n');
                    }
                }
            }
        }
    }

    pub async fn close(&self) {
        if self.session.lock().unwrap().is_none() {
            return;
        }
        let _ = tokio::time::timeout(GRACE, async {
            if let Ok(token) = self.token().await {
                let request = self.client.delete(self.url.clone());
                let _ = self.identify(request, token.as_deref()).send().await;
            }
        })
        .await;
    }
}
