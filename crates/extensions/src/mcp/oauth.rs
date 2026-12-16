//! An MCP server may be public, or direct us to an OAuth issuer. Only
//! the person can start a sign-in; a model call can only renew one.

mod discovery;

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chrono::{TimeDelta, Utc};
use reqwest::{Client, header, redirect::Policy};
use rumbo_credentials::{Grant, Registration, Store};
use rumbo_serve::{Caller, Failure};
use rumbo_signin::{Browser, Denied, Visit, exchange, hold, renewal};
use serde::Deserialize;
use serde_json::json;

use super::{Config, Place};
use discovery::Endpoints;
pub use discovery::safe;

pub struct OAuth {
    server: String,
    client_id: String,
    client: Client,
    browser: Browser,
    store: Store,
    hint: OnceLock<String>,
}

fn words(error: rumbo_credentials::Error) -> Failure {
    Failure::new(error.to_string())
}

impl OAuth {
    pub fn new(place: &Place, config: &Config) -> Result<Self, Failure> {
        let client = Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| Failure::new("cannot start the OAuth client"))?;
        Ok(Self {
            server: config.url.clone(),
            client_id: config.client_id.clone(),
            client,
            browser: place.browser.clone(),
            store: Store::new(&place.credentials, "mcp"),
            hint: OnceLock::new(),
        })
    }

    pub fn require_login(&self, headers: &header::HeaderMap) {
        let hint = headers
            .get_all(header::WWW_AUTHENTICATE)
            .iter()
            .find_map(|value| {
                value
                    .to_str()
                    .ok()?
                    .split_once("resource_metadata=\"")?
                    .1
                    .split_once('"')
                    .map(|(hint, _)| hint.to_string())
            });
        let _ = self.hint.set(hint.unwrap_or_default());
    }

    pub fn refused(&self) -> bool {
        self.hint.get().is_some()
    }

    pub fn grant(&self) -> Result<Option<Grant>, Failure> {
        self.store.grant(&self.server).map_err(words)
    }

    pub async fn token(self: &Arc<Self>) -> Result<Option<String>, Failure> {
        let Some(grant) = self.grant()? else {
            return Ok(None);
        };
        safe(&self.address()?)?;
        if grant
            .expires_at
            .is_some_and(|expiry| expiry <= Utc::now() + TimeDelta::minutes(1))
        {
            return self.renew(grant.access_token).await;
        }
        Ok(Some(grant.access_token))
    }

    pub async fn renew(self: &Arc<Self>, stale: String) -> Result<Option<String>, Failure> {
        let auth = self.clone();
        renewal(async move {
            let held = hold(&auth.store).await?;
            let Some(grant) = auth.grant()? else {
                return Ok(None);
            };
            if grant.access_token != stale {
                return Ok(Some(grant.access_token));
            }
            if grant.refresh_token.is_empty() {
                held.set_grant(&auth.server, None).map_err(words)?;
                return Ok(None);
            }

            let registration = auth.store.registration(&auth.server).map_err(words)?;
            let endpoints = auth.discover().await?;
            let fields = [
                ("grant_type", "refresh_token"),
                ("refresh_token", grant.refresh_token.as_str()),
                ("client_id", &registration.client_id),
                ("resource", &auth.server),
            ];
            let issued = exchange::<Tokens>(&auth.client, endpoints.token_endpoint, &fields).await;
            let next = match issued {
                Ok(tokens) => tokens.grant(grant.refresh_token)?,
                Err(Denied::Refused { code, .. })
                    if matches!(
                        code.as_str(),
                        "invalid_grant" | "invalid_token" | "invalid_refresh_token"
                    ) =>
                {
                    held.set_grant(&auth.server, None).map_err(words)?;
                    return Ok(None);
                }
                Err(_) => {
                    return Err(Failure::new(
                        "the authorization server could not renew the sign-in",
                    ));
                }
            };
            let token = next.access_token.clone();
            held.set_grant(&auth.server, Some(next)).map_err(words)?;
            Ok(Some(token))
        })
        .await
    }

    pub async fn logout(&self) -> Result<(), Failure> {
        hold(&self.store)
            .await?
            .set_grant(&self.server, None)
            .map_err(words)
    }

    pub async fn login(&self, caller: &Caller) -> Result<(), Failure> {
        let endpoints = self.discover().await?;
        let mut visit = Visit::start("/callback").await?;
        let client_id = self.register(&endpoints, visit.redirect()).await?;
        let mut url = endpoints.authorization_endpoint;
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", &client_id),
            ("redirect_uri", visit.redirect()),
            ("state", &visit.state),
            ("code_challenge", &visit.challenge()),
            ("code_challenge_method", "S256"),
            ("resource", &self.server),
        ]);
        if !endpoints.scopes.is_empty() {
            url.query_pairs_mut()
                .append_pair("scope", &endpoints.scopes.join(" "));
        }
        let back = visit
            .go(
                url.as_str(),
                "Sign in to the MCP server",
                &self.browser,
                caller,
            )
            .await?;
        if back.has("error") {
            return Err(Failure::new("the server refused the sign-in"));
        }
        let code = back
            .one("code")
            .filter(|c| !c.is_empty())
            .ok_or_else(|| Failure::new("the server did not finish the sign-in"))?;
        let fields = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", visit.redirect()),
            ("client_id", &client_id),
            ("code_verifier", &visit.verifier),
            ("resource", &self.server),
        ];
        let tokens: Tokens = exchange(&self.client, endpoints.token_endpoint, &fields)
            .await
            .map_err(|_| Failure::new("the authorization server did not issue tokens"))?;
        let grant = tokens.grant(String::new())?;
        let held = hold(&self.store).await?;
        held.set_registration(
            &self.server,
            &Registration {
                client_id,
                ..Registration::default()
            },
        )
        .map_err(words)?;
        held.set_grant(&self.server, Some(grant)).map_err(words)
    }

    async fn register(&self, endpoints: &Endpoints, redirect: &str) -> Result<String, Failure> {
        if !self.client_id.is_empty() {
            return Ok(self.client_id.clone());
        }
        let url = endpoints.registration_endpoint.as_ref().ok_or_else(|| {
            Failure::new("register rumbo with a loopback redirect and set client_id; this server does not register clients automatically")
        })?;
        let data = json!({
            "client_name": "rumbo",
            "redirect_uris": [redirect],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        });

        let request = self
            .client
            .post(url.clone())
            .header(header::CONTENT_TYPE, "application/json")
            .body(data.to_string());
        #[derive(Deserialize)]
        struct Registered {
            client_id: String,
        }
        self.metadata::<Registered>(request)
            .await
            .map(|r| r.client_id)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Failure::new("the authorization server did not register rumbo"))
    }
}

#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
    scope: Option<String>,
}

impl Tokens {
    fn grant(self, previous: String) -> Result<Grant, Failure> {
        if self.access_token.is_empty() {
            return Err(Failure::new("the server gave no access token"));
        }
        let expires_at = self
            .expires_in
            .filter(|s| *s > 0)
            .and_then(TimeDelta::try_seconds)
            .and_then(|delta| Utc::now().checked_add_signed(delta));
        Ok(Grant {
            access_token: self.access_token,
            refresh_token: self
                .refresh_token
                .filter(|s| !s.is_empty())
                .unwrap_or(previous),
            expires_at,
            scopes: self
                .scope
                .unwrap_or_default()
                .split_whitespace()
                .map(String::from)
                .collect(),
            subject: String::new(),
            email: String::new(),
            refresh_after: None,
            id_token: String::new(),
        })
    }
}
