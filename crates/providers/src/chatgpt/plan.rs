use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{TimeDelta, Utc};
use reqwest::redirect::Policy;
use reqwest::{Client, Method, Response, StatusCode};
use rumbo_credentials::{Grant, Held, Store};
use rumbo_serve::Failure;
use serde::Deserialize;

use super::issuer::{Issuer, Unrenewed};
use super::{Addresses, RESOURCE, USAGE, words};
use crate::http::{self, Refused};
use crate::openai::{self, responses};

/// How long before it expires a token is renewed, so that it does not while
/// a request is on its way.
const MARGIN: TimeDelta = TimeDelta::seconds(60);

/// How often it is looked whether another process is done with the file of
/// the sign-in.
const LOOK: Duration = Duration::from_millis(50);

/// The header the plan's server takes the name of a conversation from. It
/// ignores the one in the body and makes one up for each request, so without
/// this a request rarely reaches the server that has the one before in its
/// cache.
const CONVERSATION: &str = "session_id";

/// The API, used with what signing in gave. The sign-in is read for every
/// request, so a renewal made in another process of the provider applies at
/// once.
pub struct Plan {
    pub store: Store,
    pub issuer: Issuer,
    client: Client,
    api: String,
}

impl Plan {
    pub fn new(store: Store, at: &Addresses) -> Result<Self, Failure> {
        // Followed, a redirect could take the conversation somewhere else.
        let client = http::client(Policy::none())?;

        Ok(Self {
            store,
            issuer: Issuer::new(&at.issuer, client.clone()),
            client,
            api: at.api.clone(),
        })
    }

    pub async fn get(self: &Arc<Self>, path: &str) -> Result<Response, Failure> {
        self.send(Method::GET, path, None, "").await
    }

    /// Sends a request with the sign-in, and once more, with the sign-in
    /// renewed, when ChatGPT does not take it.
    async fn send(
        self: &Arc<Self>,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        conversation: &str,
    ) -> Result<Response, Failure> {
        let mut request = self.client.request(method, format!("{}{path}", self.api));

        if !conversation.is_empty() {
            request = request.header(CONVERSATION, conversation);
        }

        if let Some(body) = body {
            request = request
                .header("content-type", "application/json")
                .header("accept", "text/event-stream")
                .body(body);
        }

        let token = self.token(None).await?;
        let again = request.try_clone();

        let mut answered = http::send(request.bearer_auth(&token)).await;

        if let (Err(Refused::Said(StatusCode::UNAUTHORIZED, _)), Some(again)) = (&answered, again) {
            let token = self.token(Some(token)).await?;

            answered = http::send(again.bearer_auth(token)).await;
        }

        answered.map_err(|refused| match refused {
            Refused::Lost(failure) => failure,
            Refused::Said(status, said) => refusal(status, &said),
        })
    }

    /// The token of the next request. The sign-in is renewed first when it
    /// is about to expire, or when the one that was `refused` is still the
    /// one that is kept.
    async fn token(self: &Arc<Self>, refused: Option<String>) -> Result<String, Failure> {
        let grant = self.grant()?;

        if is_fresh(&grant, refused.as_deref()) {
            return Ok(grant.access_token);
        }

        // It goes on when who waits for it is cancelled: a sign-in is
        // renewed with a token that works once, so leaving in the middle
        // would lose it.
        let plan = self.clone();
        let renewing = tokio::spawn(async move { plan.renewed(refused.as_deref()).await });

        renewing
            .await
            .map_err(|error| Failure::new(format!("the sign-in could not be renewed: {error}")))?
    }

    /// Renews the sign-in. Only one process does at a time, and one that
    /// finds it renewed by another takes that.
    async fn renewed(&self, refused: Option<&str>) -> Result<String, Failure> {
        let held = self.hold().await?;
        let grant = self.grant()?;

        if is_fresh(&grant, refused) {
            return Ok(grant.access_token);
        }

        let now = Utc::now();

        // One the server does not renew yet is used while it lasts.
        if grant.refresh_after.is_some_and(|after| now < after) {
            if now < grant.expires_at && refused != Some(grant.access_token.as_str()) {
                return Ok(grant.access_token);
            }

            return Err(Failure::transient(
                "the ChatGPT sign-in cannot be renewed yet; trying again shortly",
            ));
        }

        let known = self.store.registration(RESOURCE).map_err(words)?;

        match self.issuer.renew(&known.client_id, grant).await {
            Ok(renewed) => {
                let token = renewed.access_token.clone();

                held.set_grant(RESOURCE, Some(renewed)).map_err(words)?;

                Ok(token)
            }

            Err(Unrenewed::Over) => {
                held.set_grant(RESOURCE, None).map_err(words)?;

                Err(Failure::new(
                    "the ChatGPT sign-in has expired or was taken back; /login signs in again",
                ))
            }

            // Anything else, such as the network, leaves it to try again.
            Err(Unrenewed::Failed(why)) => Err(Failure::transient(format!(
                "the ChatGPT sign-in could not be renewed: {why}"
            ))),
        }
    }

    fn grant(&self) -> Result<Grant, Failure> {
        self.store.grant(RESOURCE).map_err(words)?.ok_or_else(|| {
            Failure::new(
                "rumbo is not signed in to ChatGPT; /login signs in, so requests use your \
                 ChatGPT plan",
            )
        })
    }

    /// Waits until the file of the sign-in is this one's to change. What
    /// has it may be in this process, so the wait lets the rest go on.
    pub async fn hold(&self) -> Result<Held<'_>, Failure> {
        loop {
            if let Some(held) = self.store.try_hold().map_err(words)? {
                return Ok(held);
            }

            tokio::time::sleep(LOOK).await;
        }
    }
}

fn is_fresh(grant: &Grant, refused: Option<&str>) -> bool {
    refused != Some(grant.access_token.as_str()) && Utc::now() + MARGIN < grant.expires_at
}

#[async_trait]
impl responses::Speaker for Arc<Plan> {
    /// The plan's server refuses a request that has one.
    const TAKES_LIMITS: bool = false;

    async fn ask(&self, body: Vec<u8>, conversation: &str) -> Result<Response, Failure> {
        self.send(Method::POST, responses::PATH, Some(body), conversation)
            .await
    }

    fn failure(&self, code: &str, message: &str) -> Failure {
        failure(code, message)
    }
}

/// The failure of a person who used what their plan, or the limit they set
/// for rumbo, lets them.
const LIMIT: &str = "subscription_sharing_usage_limit_exceeded";

/// What a failure of the plan means: one the person has to act on, one
/// worth trying again, or what it means of any server of the API.
fn failure(code: &str, message: &str) -> Failure {
    match code {
        LIMIT => Failure::new(format!(
            "usage limit reached: review your plan or rumbo's limit in your ChatGPT settings, \
             {USAGE}"
        )),

        "subscription_sharing_usage_unavailable" | "subscription_sharing_user_unavailable" => {
            Failure::transient(format!(
                "ChatGPT could not check the plan's usage now: {message}"
            ))
        }

        "subscription_sharing_user_not_eligible" => Failure::new(format!(
            "your ChatGPT plan cannot be used here, for this account, workspace, or policy: \
             {message}"
        )),

        "subscription_sharing_unsupported_capability" => Failure::new(format!(
            "your ChatGPT plan does not take part of this request: {message}"
        )),

        "subscription_sharing_invalid_user" => Failure::new(format!(
            "ChatGPT did not take the sign-in; /login signs in again: {message}"
        )),

        _ => openai::failure(code, message),
    }
}

/// What it means that the server did not take a request.
fn refusal(status: StatusCode, said: &str) -> Failure {
    let (code, message) = read(said);

    if code.is_empty() {
        return Refused::Said(status, message).failure(|_, _| false);
    }

    let failure = failure(&code, &message);

    // What fails for the moment is worth trying again, but for a limit,
    // which is the person's to act on.
    if code != LIMIT && http::is_temporary(status) && !failure.is_overflow() {
        return failure.passing();
    }

    failure
}

/// The code and the message of what the server says of a failure, in either
/// of the forms it has.
fn read(said: &str) -> (String, String) {
    #[derive(Deserialize)]
    struct Said {
        error: Option<Named>,
        detail: Option<String>,
    }

    #[derive(Deserialize)]
    struct Named {
        code: Option<String>,
        message: Option<String>,
        param: Option<String>,
    }

    match serde_json::from_str(said) {
        Ok(Said {
            error: Some(error), ..
        }) => {
            let mut message = error.message.unwrap_or_default();

            if let Some(param) = error.param.filter(|param| !param.is_empty()) {
                message.push_str(&format!(" ({param})"));
            }

            (error.code.unwrap_or_default(), message)
        }

        Ok(Said {
            detail: Some(detail),
            ..
        }) => (String::new(), detail),

        _ => (String::new(), said.to_string()),
    }
}
