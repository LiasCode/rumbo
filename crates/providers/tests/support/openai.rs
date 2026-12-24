//! OpenAI as the provider of the ChatGPT plans meets it: where accounts sign
//! in, and the API the plan is used through. One server plays both.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD as BASE64;
use getrandom::SysRng;
use rsa::traits::PublicKeyParts;
use rsa::{Pkcs1v15Sign, PrivateKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::form_urlencoded;

use super::server::{Reply, Sent, Server, answer, events};

pub const CLIENT: &str = "oaiapp_test";
pub const SUBJECT: &str = "user-1";
pub const EMAIL: &str = "person@example.com";
pub const RESOURCE: &str = "https://api.openai.com/v1";
pub const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";

/// The key that signs who an account is. Making one takes a while, so it is
/// made once.
static KEY: LazyLock<PrivateKey> = LazyLock::new(|| PrivateKey::new(&mut SysRng, 1024).unwrap());

/// The fields of a form or of an address.
pub type Fields = HashMap<String, String>;

#[derive(Default)]
pub struct State {
    /// What the browser asked for, each time it was sent here to sign in.
    pub authorized: Vec<Fields>,
    /// The codes given out, with what they were asked with.
    codes: HashMap<String, Fields>,
    /// The tokens given out that renew a sign-in and were not used yet.
    renewing: HashSet<String>,
    /// The tokens the API takes.
    pub valid: HashSet<String>,
    issued: usize,
    pub revoked: Vec<String>,
    /// Whether the person leaves out using the plan.
    pub without_plan: bool,
    /// Whether ChatGPT does not take sign-ins back.
    pub keeps: bool,
    /// Whether it takes its time to renew a sign-in.
    pub slow: bool,
    /// What the next proofs of who an account is claim instead.
    pub claims: Value,
    /// What is done to the next proofs once they are signed.
    pub forge: Option<fn(String) -> String>,
    /// What the API answers instead of a completion.
    pub refusal: Option<Reply>,
}

pub struct OpenAi {
    pub server: Server,
    state: Arc<Mutex<State>>,
}

impl OpenAi {
    pub async fn start() -> Self {
        let state: Arc<Mutex<State>> = Arc::default();

        let server = Server::start({
            let state = state.clone();

            move |sent| state.lock().unwrap().answer(sent)
        })
        .await;

        Self { server, state }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Where the browser is sent back to when the person agrees at
    /// `address`.
    pub fn agree(&self, address: &str) -> String {
        let (_, query) = address.split_once('?').unwrap();

        self.state().agree(query)
    }

    /// The requests for an answer, in order.
    pub fn asked(&self) -> Vec<Sent> {
        let mut sent = self.server.sent();

        sent.retain(|sent| sent.path == "/v1/responses");

        sent
    }
}

impl State {
    fn answer(&mut self, sent: &Sent) -> Reply {
        let here = format!("http://{}", sent.headers["host"]);
        let (path, query) = sent.path.split_once('?').unwrap_or((&sent.path, ""));

        match path {
            "/.well-known/openid-configuration" => answer(
                200,
                json!({
                    "issuer": here,
                    "authorization_endpoint": format!("{here}/authorize"),
                    "token_endpoint": format!("{here}/token"),
                    "jwks_uri": format!("{here}/jwks"),
                    "revocation_endpoint": format!("{here}/revoke"),
                }),
            ),

            "/jwks" => {
                let key = KEY.as_public_key();

                answer(
                    200,
                    json!({"keys": [{
                        "kty": "RSA",
                        "kid": "k1",
                        "n": BASE64.encode(key.n_bytes()),
                        "e": BASE64.encode(key.e_bytes()),
                    }]}),
                )
            }

            "/authorize" => Reply::Elsewhere(self.agree(query)),
            "/token" => self.token(&here, &fields(&sent.written)),

            "/revoke" => {
                self.revoked.push(fields(&sent.written)["token"].clone());

                match self.keeps {
                    true => answer(503, json!({})),
                    false => answer(200, json!({})),
                }
            }

            "/v1/models" if self.takes(sent) => answer(
                200,
                json!({"models": [
                    {"slug": "gpt-a", "display_name": "GPT A", "visibility": "list",
                        "description": "For everyday work.",
                        "context_window": 500_000, "max_context_window": 872_000,
                        "supported_reasoning_levels": [{"effort": "low"}, {"effort": "max"},
                            {"effort": "ultra"}],
                        "service_tiers": [{"id": "priority", "name": "Fast",
                            "description": "2x speed"}]},
                    {"slug": "gpt-hidden", "display_name": "Hidden", "visibility": "hide",
                        "context_window": 1000},
                    {"slug": "gpt-b", "display_name": "GPT B", "visibility": "list",
                        "description": null, "supported_reasoning_levels": null},
                ]}),
            ),

            "/v1/responses" if self.takes(sent) => match &self.refusal {
                Some(refusal) => refusal.clone(),

                None => events(&[
                    json!({"type": "response.output_text.delta", "delta": "Hi"}),
                    json!({"type": "response.completed", "response": {
                        "status": "completed",
                        "output": [{"type": "message",
                            "content": [{"type": "output_text", "text": "Hi"}]}],
                        "usage": {"input_tokens": 10, "output_tokens": 1}}}),
                ]),
            },

            "/v1/models" | "/v1/responses" => answer(
                401,
                json!({"error": {"code": "subscription_sharing_invalid_user",
                    "message": "not taken"}}),
            ),

            _ => answer(404, json!({})),
        }
    }

    fn takes(&self, sent: &Sent) -> bool {
        sent.key()
            .and_then(|key| key.strip_prefix("Bearer "))
            .is_some_and(|token| self.valid.contains(token))
    }

    /// Gives a code to who asked with `query`, and returns the address that
    /// takes it back.
    fn agree(&mut self, query: &str) -> String {
        let asked = fields(query);
        let code = format!("code-{}", self.authorized.len() + 1);

        let mut back = form_urlencoded::Serializer::new(String::new());

        back.append_pair("code", &code)
            .append_pair("state", &asked["state"]);

        if asked["client_id"] == "dynamic_agent_client" {
            back.append_pair("client_id", CLIENT);
        }

        let address = format!("{}?{}", asked["redirect_uri"], back.finish());

        self.authorized.push(asked.clone());
        self.codes.insert(code, asked);

        address
    }

    /// Gives tokens for a code, once, or for a token that renews, once.
    fn token(&mut self, here: &str, form: &Fields) -> Reply {
        let refuse = |code: &str| answer(400, json!({"error": code}));

        if form["resource"] != RESOURCE || form["client_id"] != CLIENT {
            return refuse("invalid_client");
        }

        let is_renewal = form["grant_type"] == "refresh_token";

        let nonce = if is_renewal {
            if !self.renewing.remove(&form["refresh_token"]) {
                return refuse("refresh_token_reused");
            }

            None
        } else {
            let Some(asked) = self.codes.remove(&form["code"]) else {
                return refuse("invalid_grant");
            };

            let challenge = BASE64.encode(Sha256::digest(&form["code_verifier"]));

            if challenge != asked["code_challenge"] || form["redirect_uri"] != asked["redirect_uri"]
            {
                return refuse("invalid_grant");
            }

            Some(asked["nonce"].clone())
        };

        self.issued += 1;

        let access = format!("access-{}", self.issued);
        let renew = format!("refresh-{}", self.issued);

        self.valid.insert(access.clone());
        self.renewing.insert(renew.clone());

        let scope = match self.without_plan {
            true => "openid profile email offline_access",
            false => SCOPES,
        };

        let tokens = json!({
            "access_token": access,
            "refresh_token": renew,
            "token_type": "Bearer",
            "expires_in": 3600,
            "scope": scope,
            "id_token": self.proof(here, nonce),
        });

        match is_renewal && self.slow {
            true => Reply::Late(tokens.to_string()),
            false => answer(200, tokens),
        }
    }

    /// A signed proof of who the account is.
    fn proof(&self, here: &str, nonce: Option<String>) -> String {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();

        let mut claims = json!({
            "iss": here, "aud": CLIENT, "sub": SUBJECT, "email": EMAIL, "nonce": nonce,
            "iat": now, "exp": now + 3600,
        });

        for (name, value) in self.claims.as_object().into_iter().flatten() {
            claims[name] = value.clone();
        }

        let part = |value: &Value| BASE64.encode(value.to_string());
        let header = part(&json!({"alg": "RS256", "kid": "k1"}));
        let content = format!("{header}.{}", part(&claims));

        let signature = KEY
            .sign(Pkcs1v15Sign::new::<Sha256>(), &Sha256::digest(&content))
            .unwrap();

        let proof = format!("{content}.{}", BASE64.encode(signature));

        match self.forge {
            Some(forge) => forge(proof),
            None => proof,
        }
    }
}

fn fields(written: &str) -> Fields {
    form_urlencoded::parse(written.as_bytes())
        .into_owned()
        .collect()
}
