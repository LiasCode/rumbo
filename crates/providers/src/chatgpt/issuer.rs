use chrono::{DateTime, TimeDelta, Utc};
use reqwest::{Client, StatusCode};
use rumbo_credentials::{Grant, Registration};
use rumbo_serve::Failure;
use rumbo_signin::{Answer, Visit};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::sync::OnceCell;
use url::{Url, form_urlencoded};

use super::RESOURCE;
use super::identity::{self, Identity, Keys, Unproven};
use crate::http::{self, Refused};

const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";

/// The client that stands for an installation OpenAI does not know yet,
/// which signing in registers.
const NEW_CLIENT: &str = "dynamic_agent_client";

/// What a person is told that asks them.
const APP: &str = "rumbo";

/// What says that a sign-in can no longer be renewed, so only signing in
/// again helps.
const OVER: [&str; 6] = [
    "invalid_grant",
    "invalid_refresh_token",
    "token_expired",
    "refresh_token_expired",
    "refresh_token_invalidated",
    "refresh_token_reused",
];

/// Who signs the person in, and renews what that gave. It is OAuth, with
/// PKCE and a redirect to this machine, during which this installation is
/// registered as a client of its own.
pub struct Issuer {
    address: String,
    client: Client,
    endpoints: OnceCell<Endpoints>,
}

/// Where the issuer does each thing, as it says itself.
#[derive(Deserialize)]
struct Endpoints {
    issuer: String,
    authorization_endpoint: Url,
    token_endpoint: Url,
    jwks_uri: Url,
    revocation_endpoint: Option<Url>,
}

/// A request to sign in, which the browser takes there.
pub struct Request<'a> {
    pub redirect: &'a str,
    pub state: &'a str,
    /// Comes back in the proof of who signed in.
    pub nonce: &'a str,
    pub challenge: &'a str,
    /// This installation, whose client is empty when it has none.
    pub known: &'a Registration,
    /// The account that signed in before, which is offered first.
    pub email: Option<&'a str>,
}

/// What the browser comes back with when the person agreed.
pub struct Agreed {
    pub code: String,
    /// The client this installation is to OpenAI.
    pub client_id: String,
}

/// Why a sign-in was not renewed.
pub enum Unrenewed {
    /// It cannot be any more.
    Over,
    /// It may be later.
    Failed(String),
}

/// What the issuer answers to a request for tokens.
#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: String,
    #[serde(default)]
    id_token: String,
    token_type: String,
    expires_in: i64,
    /// Not said, it is the same as before.
    scope: Option<String>,
    earliest_refresh_at: Option<Moment>,
}

/// A time, which comes as seconds or as a date.
#[derive(Deserialize)]
#[serde(untagged)]
enum Moment {
    Seconds(i64),
    Date(DateTime<Utc>),
    Other(serde::de::IgnoredAny),
}

/// Why a request for tokens gave none.
enum Denied {
    /// The issuer refused, with the code of OAuth that says why.
    Refused {
        code: String,
        why: String,
    },
    Failed(String),
}

impl Denied {
    fn words(self) -> String {
        match self {
            Self::Refused { code, why } => format!("ChatGPT refused the sign-in: {code} {why}")
                .trim_end()
                .to_string(),
            Self::Failed(why) => why,
        }
    }
}

impl Issuer {
    pub fn new(address: &str, client: Client) -> Self {
        Self {
            address: address.to_string(),
            client,
            endpoints: OnceCell::new(),
        }
    }

    /// The address the browser opens to sign in.
    pub async fn address(&self, request: &Request<'_>) -> Result<String, Failure> {
        let mut address = self
            .endpoints()
            .await
            .map_err(Failure::new)?
            .authorization_endpoint
            .clone();

        let is_new = request.known.client_id.is_empty();

        let client_id = match is_new {
            true => NEW_CLIENT,
            false => &request.known.client_id,
        };

        address.query_pairs_mut().extend_pairs([
            ("client_id", client_id),
            ("response_type", "code"),
            ("redirect_uri", request.redirect),
            ("scope", SCOPES),
            ("resource", RESOURCE),
            ("state", request.state),
            ("nonce", request.nonce),
            ("code_challenge", request.challenge),
            ("code_challenge_method", "S256"),
            ("ext_agent_host_id", &request.known.host_id),
        ]);

        if is_new {
            address
                .query_pairs_mut()
                .append_pair("agent_name_hint", APP);
        }

        if let Some(email) = request.email.filter(|email| !email.is_empty()) {
            address.query_pairs_mut().append_pair("login_hint", email);
        }

        Ok(address.into())
    }

    /// Exchanges the code the browser came back with for what signing in
    /// gives, once it is known whose it is.
    pub async fn redeem(
        &self,
        client_id: &str,
        code: &str,
        visit: &Visit,
        nonce: &str,
    ) -> Result<Grant, Failure> {
        let tokens = self
            .tokens(&[
                ("grant_type", "authorization_code"),
                ("client_id", client_id),
                ("code", code),
                ("code_verifier", &visit.verifier),
                ("redirect_uri", visit.redirect()),
            ])
            .await
            .map_err(|denied| Failure::new(denied.words()))?;

        if tokens.id_token.is_empty() {
            return Err(Failure::new(
                "ChatGPT did not say who signed in; /login tries again",
            ));
        }

        let who = self
            .identity(&tokens.id_token, client_id, Some(nonce))
            .await
            .map_err(|unproven| {
                Failure::new(match unproven {
                    Unproven::NoKeys => {
                        "ChatGPT's keys could not be fetched to check who signed in; try again \
                         shortly"
                    }
                    Unproven::Invalid => {
                        "ChatGPT's proof of who signed in could not be verified; /login tries \
                         again"
                    }
                })
            })?;

        Ok(tokens.grant(who, Vec::new()))
    }

    /// Renews what signing in gave, which the new one takes the place of.
    pub async fn renew(&self, client_id: &str, grant: Grant) -> Result<Grant, Unrenewed> {
        let tokens = self
            .tokens(&[
                ("grant_type", "refresh_token"),
                ("client_id", client_id),
                ("refresh_token", &grant.refresh_token),
            ])
            .await
            .map_err(|denied| match denied {
                Denied::Refused { code, .. } if OVER.contains(&code.as_str()) => Unrenewed::Over,
                denied => Unrenewed::Failed(denied.words()),
            })?;

        // When it comes with a proof of who it is, it is the same account's.
        // That its keys cannot be fetched says nothing against it.
        if !tokens.id_token.is_empty() {
            match self.identity(&tokens.id_token, client_id, None).await {
                Ok(who) if who.subject == grant.subject => {}
                Err(Unproven::NoKeys) => {}
                _ => return Err(Unrenewed::Over),
            }
        }

        let who = Identity {
            subject: grant.subject,
            email: grant.email,
        };

        let mut renewed = tokens.grant(who, grant.scopes);

        if renewed.id_token.is_empty() {
            renewed.id_token = grant.id_token;
        }

        Ok(renewed)
    }

    /// Has the issuer take back what renews a sign-in, and returns whether
    /// it said that it did.
    pub async fn take_back(&self, client_id: &str, refresh_token: &str) -> bool {
        let Ok(endpoints) = self.endpoints().await else {
            return false;
        };

        let Some(address) = &endpoints.revocation_endpoint else {
            return false;
        };

        let form = [
            ("token", refresh_token),
            ("token_type_hint", "refresh_token"),
            ("client_id", client_id),
        ];

        self.post(address, &form).await.is_ok()
    }

    async fn tokens(&self, form: &[(&str, &str)]) -> Result<Tokens, Denied> {
        #[derive(Deserialize)]
        struct Said {
            error: Option<String>,
            error_description: Option<String>,
        }

        let endpoints = self.endpoints().await.map_err(Denied::Failed)?;
        let form = [form, &[("resource", RESOURCE)]].concat();

        let said = match self.post(&endpoints.token_endpoint, &form).await {
            Ok(said) => said,
            Err(Refused::Lost(failure)) => return Err(Denied::Failed(failure.to_string())),

            Err(Refused::Said(status, said)) => {
                let said = serde_json::from_str(&said).unwrap_or(Said {
                    error: None,
                    error_description: None,
                });

                return Err(Denied::Refused {
                    code: said.error.unwrap_or_else(|| status.to_string()),
                    why: said.error_description.unwrap_or_default(),
                });
            }
        };

        // What is wrong with them is not said, since that could quote them.
        serde_json::from_str(&said)
            .ok()
            .filter(Tokens::are_whole)
            .ok_or_else(|| {
                Denied::Failed(
                    "ChatGPT answered the sign-in without the tokens it should".to_string(),
                )
            })
    }

    /// Who a proof of identity says the account is, checked with the
    /// issuer's keys.
    async fn identity(
        &self,
        proof: &str,
        client_id: &str,
        nonce: Option<&str>,
    ) -> Result<Identity, Unproven> {
        let endpoints = self.endpoints().await.map_err(|_| Unproven::NoKeys)?;

        let keys: Keys = self
            .read(endpoints.jwks_uri.clone())
            .await
            .map_err(|_| Unproven::NoKeys)?;

        identity::verify(proof, &keys, &self.address, client_id, nonce)
    }

    /// Asks the issuer where it does each thing, once, and refuses one that
    /// points anywhere but to itself.
    async fn endpoints(&self) -> Result<&Endpoints, String> {
        self.endpoints
            .get_or_try_init(|| async {
                let address = format!("{}/.well-known/openid-configuration", self.address);

                let said: Endpoints = match Url::parse(&address) {
                    Ok(address) => self.read(address).await,
                    Err(error) => Err(error.to_string()),
                }
                .map_err(|why| {
                    format!("ChatGPT's sign-in configuration could not be read: {why}")
                })?;

                if !said.are_of(&self.address) {
                    return Err("ChatGPT's sign-in configuration could not be verified".to_string());
                }

                Ok(said)
            })
            .await
    }

    async fn read<T: DeserializeOwned>(&self, address: Url) -> Result<T, String> {
        let request = self
            .client
            .get(address)
            .header("accept", "application/json");

        let response = http::send(request)
            .await
            .map_err(|refused| refused.failure(|_, _| false).to_string())?;

        http::read(response)
            .await
            .map_err(|failure| failure.to_string())
    }

    /// Posts a form, and returns all that is answered to it.
    async fn post(&self, address: &Url, form: &[(&str, &str)]) -> Result<String, Refused> {
        let body = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();

        let request = self
            .client
            .post(address.clone())
            .header("accept", "application/json")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body);

        let response = http::send(request).await?;
        let status = response.status();

        match response.text().await {
            Ok(said) if status == StatusCode::OK => Ok(said),
            Ok(said) => Err(Refused::Said(status, said)),
            Err(error) => Err(Refused::Lost(Failure::transient(error.to_string()))),
        }
    }
}

impl Endpoints {
    fn are_of(&self, address: &str) -> bool {
        let Ok(issuer) = Url::parse(address) else {
            return false;
        };

        let all = [
            &self.authorization_endpoint,
            &self.token_endpoint,
            &self.jwks_uri,
        ];

        self.issuer == address
            && all
                .into_iter()
                .chain(&self.revocation_endpoint)
                .all(|endpoint| endpoint.origin() == issuer.origin())
    }
}

impl Tokens {
    fn are_whole(&self) -> bool {
        self.token_type.eq_ignore_ascii_case("bearer")
            && !self.access_token.is_empty()
            && !self.refresh_token.is_empty()
            && self.expires_in > 0
    }

    /// What they give to `who`, with the scopes of `before` when they say
    /// none.
    fn grant(self, who: Identity, before: Vec<String>) -> Grant {
        let scopes = match self.scope {
            Some(scopes) => scopes.split_whitespace().map(String::from).collect(),
            None => before,
        };

        let refresh_after = match self.earliest_refresh_at {
            Some(Moment::Seconds(seconds)) => {
                DateTime::from_timestamp(seconds, 0).filter(|_| seconds > 0)
            }
            Some(Moment::Date(date)) => Some(date),
            Some(Moment::Other(_)) | None => None,
        };

        Grant {
            subject: who.subject,
            email: who.email,
            access_token: self.access_token,
            refresh_token: self.refresh_token,
            expires_at: Utc::now()
                + TimeDelta::try_seconds(self.expires_in).unwrap_or(TimeDelta::zero()),
            refresh_after,
            scopes,
            id_token: self.id_token,
        }
    }
}

/// Reads what the browser came back with, where `saved` is the client this
/// installation was, or empty.
pub fn came_back(answer: &Answer, saved: &str) -> Result<Agreed, Failure> {
    match answer.one("error") {
        Some("access_denied") => {
            return Err(Failure::new(
                "the sign-in was declined in the browser; nothing changed",
            ));
        }

        Some(error) => {
            let why = answer.one("error_description").unwrap_or_default();

            return Err(Failure::new(
                format!("the sign-in failed: {error} {why}").trim_end(),
            ));
        }

        None => {}
    }

    let Some(code) = answer.one("code") else {
        return Err(Failure::new(
            "ChatGPT did not finish the sign-in; /login tries again",
        ));
    };

    // A new installation is told the client it is, and one that is known
    // may be told again.
    let said = answer.one("client_id").unwrap_or(saved);

    let is_client = !said.is_empty()
        && said != NEW_CLIENT
        && said.len() <= 200
        && said
            .chars()
            .all(|each| each.is_ascii_alphanumeric() || matches!(each, '_' | '-'));

    if !is_client || (!saved.is_empty() && said != saved) {
        return Err(Failure::new(
            "ChatGPT did not finish registering rumbo; /login tries again",
        ));
    }

    Ok(Agreed {
        code: code.to_string(),
        client_id: said.to_string(),
    })
}

/// A name for this installation that says nothing of the person or of the
/// computer: a random UUID.
pub fn host_id() -> Result<String, Failure> {
    let mut bytes = [0; 16];

    getrandom::fill(&mut bytes)
        .map_err(|error| Failure::new(format!("the system gives no random bytes: {error}")))?;

    // What says which kind of UUID it is.
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;

    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();

    Ok(format!(
        "urn:uuid:{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}
