//! The provider that uses the person's ChatGPT plan: they sign in with
//! ChatGPT, and the requests go to OpenAI's Responses API with the tokens
//! that gives, drawing on what the plan includes and not on an API key.
//! OpenAI offers this to open-source programs that run where the person
//! does: <https://developers.openai.com/siwc/token-sharing-open-source>.

mod identity;
mod issuer;
mod plan;

use std::sync::Arc;

use async_trait::async_trait;
use rumbo_credentials::{Registration, Store};
use rumbo_http as http;
use rumbo_serve::wire::{
    Choice, Complete, Completed, Description, Function, Kind as Type, Listed, Listing,
};
use rumbo_serve::{Caller, Failure, Hello, Provider};
use rumbo_signin::{Browser, Visit, hold, random};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::openai::responses::Responses;
use crate::{Place, config};
use issuer::Request;
use plan::Plan;

const NAME: &str = "chatgpt";

/// What the tokens are for, which every sign-in names, and what they are
/// kept by.
const RESOURCE: &str = "https://api.openai.com/v1";

/// Where the browser comes back to on this machine. OpenAI knows this one.
const CALLBACK: &str = "/auth/callback";

/// The permission to use the person's plan. A sign-in without it does not
/// give that.
const USE_PLAN: &str = "chatgpt.tokens.use.direct";

/// Where the person sees what the plan has used, and sets the limits of
/// each program.
const USAGE: &str = "https://chatgpt.com/settings/usage";

const MODELS: &str = "/models";

/// Where OpenAI is.
#[derive(Debug, Clone)]
pub struct Addresses {
    /// Who signs the person in.
    pub issuer: String,
    /// The API the plan is used through.
    pub api: String,
}

impl Default for Addresses {
    fn default() -> Self {
        Self {
            issuer: "https://auth.openai.com".to_string(),
            api: RESOURCE.to_string(),
        }
    }
}

/// Its configuration.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Config {
    /// How many tokens the model's context holds, which the list of models
    /// does not say. 0 is not known.
    context_window: u64,
    /// The effort of the requests that choose none, as the model names it.
    /// Empty, none is sent.
    effort: String,
}

pub struct ChatGpt {
    plan: Arc<Plan>,
    config: Config,
    responses: Responses,
    browser: Browser,
}

impl ChatGpt {
    pub fn start(place: &Place, given: Option<Value>) -> Result<(Self, Hello), Failure> {
        let config: Config = rumbo_serve::configuration(given)?;

        let hello = Hello {
            name: NAME,
            config: json!(config),
            description: description(),
        };

        let store = Store::new(&place.credentials, NAME);

        let provider = Self {
            plan: Arc::new(Plan::new(store, &place.chatgpt)?),
            config,
            responses: Responses::default(),
            browser: place.browser.clone(),
        };

        Ok((provider, hello))
    }

    /// The models the plan can use, as ChatGPT lists them.
    async fn models(&self) -> Result<Listed, Failure> {
        #[derive(Deserialize)]
        struct Models {
            models: Vec<Model>,
        }

        #[derive(Deserialize)]
        struct Model {
            #[serde(default)]
            slug: String,
            #[serde(default)]
            display_name: String,
            #[serde(default)]
            visibility: String,
        }

        let models: Models = http::read(self.plan.get(MODELS).await?).await?;

        let values = models
            .models
            .into_iter()
            .filter(|model| model.visibility == "list" && !model.slug.is_empty())
            .map(|model| Listing {
                value: model.slug,
                label: model.display_name,
                ..Listing::default()
            });

        Ok(Listed {
            values: values.collect(),
        })
    }

    /// Signs in with ChatGPT in the person's browser, and keeps what that
    /// gives.
    async fn login(&self, caller: &Caller) -> Result<String, Failure> {
        let issuer = &self.plan.issuer;
        let store = &self.plan.store;

        let known = self.registration().await?;
        let before = store.grant(RESOURCE).map_err(words)?;

        let mut visit = Visit::start(CALLBACK).await?;
        let nonce = random()?;

        let request = Request {
            redirect: visit.redirect(),
            state: &visit.state,
            nonce: &nonce,
            challenge: &visit.challenge(),
            known: &known,
            email: before.as_ref().map(|before| before.email.as_str()),
        };

        let address = issuer.address(&request).await?;

        let back = visit
            .go(&address, "Continue with ChatGPT", &self.browser, caller)
            .await?;

        let back = issuer::came_back(&back, &known.client_id)?;

        // It is kept before the code is used: if that fails, trying again
        // is not one more registration.
        let known = Registration {
            client_id: back.client_id,
            ..known
        };

        hold(store)
            .await?
            .set_registration(RESOURCE, &known)
            .map_err(words)?;

        let grant = issuer
            .redeem(&known.client_id, &back.code, &visit, &nonce)
            .await?;

        // One that does not let rumbo use the plan is no use to it.
        if !grant.scopes.iter().any(|scope| scope == USE_PLAN) {
            return Err(Failure::new(
                "you signed in, but did not let rumbo use your ChatGPT plan, so nothing was \
                 kept; /login asks again",
            ));
        }

        let mut said =
            "You're using your ChatGPT plan: eligible usage in rumbo uses your ChatGPT plan"
                .to_string();

        if !grant.email.is_empty() {
            said.push_str(&format!(", signed in as {}", grant.email));
        }

        if before.is_some_and(|before| before.subject != grant.subject) {
            said.push_str(", in place of the account signed in before");
        }

        hold(store)
            .await?
            .set_grant(RESOURCE, Some(grant))
            .map_err(words)?;

        Ok(format!(
            "{said}. Manage usage in your ChatGPT settings: {USAGE}. The sign-in is kept in {}, \
             which only you can read.",
            store.path().display()
        ))
    }

    /// This installation as OpenAI knows it, which has had a name since
    /// before it first signed in.
    async fn registration(&self) -> Result<Registration, Failure> {
        let held = hold(&self.plan.store).await?;

        let mut known = self.plan.store.registration(RESOURCE).map_err(words)?;

        if known.host_id.is_empty() {
            known.host_id = issuer::host_id()?;
            held.set_registration(RESOURCE, &known).map_err(words)?;
        }

        Ok(known)
    }

    /// Forgets the sign-in here, and asks OpenAI to take it back.
    async fn logout(&self) -> Result<String, Failure> {
        let held = hold(&self.plan.store).await?;
        let store = &self.plan.store;

        let Some(grant) = store.grant(RESOURCE).map_err(words)? else {
            return Ok("rumbo is not signed in to ChatGPT".to_string());
        };

        let known = store.registration(RESOURCE).map_err(words)?;

        held.set_grant(RESOURCE, None).map_err(words)?;
        drop(held);

        let taken_back = self
            .plan
            .issuer
            .take_back(&known.client_id, &grant.refresh_token)
            .await;

        Ok(if taken_back {
            "rumbo is signed out of ChatGPT".to_string()
        } else {
            "rumbo is signed out of ChatGPT here, but ChatGPT did not confirm that it took the \
             sign-in back; disconnect rumbo in your ChatGPT settings"
                .to_string()
        })
    }

    /// Says which account the requests use, without showing its tokens.
    fn account(&self) -> Result<String, Failure> {
        let Some(grant) = self.plan.store.grant(RESOURCE).map_err(words)? else {
            return Ok(
                "not signed in to ChatGPT; /login signs in, so requests use your ChatGPT plan"
                    .to_string(),
            );
        };

        let who = match grant.email.as_str() {
            "" => "an account without an email",
            email => email,
        };

        Ok(format!(
            "signed in to ChatGPT as {who}; requests use your ChatGPT plan. Manage usage in your \
             ChatGPT settings: {USAGE}"
        ))
    }
}

#[async_trait]
impl Provider for ChatGpt {
    async fn complete(&self, params: Complete, caller: &Caller) -> Result<Completed, Failure> {
        let effort = config::effort(params.options.as_ref(), &self.config.effort)?;

        let completed = self
            .responses
            .complete(&self.plan, &params, effort.as_deref(), caller)
            .await?;

        Ok(Completed {
            context_window: Some(self.config.context_window).filter(|window| *window > 0),
            ..completed
        })
    }

    async fn invoke(
        &self,
        name: &str,
        _params: Option<Value>,
        caller: &Caller,
    ) -> Result<Value, Failure> {
        match name {
            "models" => Ok(json!(self.models().await?)),
            "login" => Ok(self.login(caller).await?.into()),
            "logout" => Ok(self.logout().await?.into()),
            "account" => Ok(self.account()?.into()),
            _ => Err(Failure::new(format!("unknown function {name:?}"))),
        }
    }
}

fn words(error: rumbo_credentials::Error) -> Failure {
    Failure::new(error.to_string())
}

fn description() -> Description {
    Description {
        model: Some(Choice {
            values: "models",
            description: "A model your ChatGPT plan can use",
            ..Choice::default()
        }),
        options: vec![Choice {
            name: "effort",
            default: Some(json!("")),
            description: "How much a reasoning model thinks, such as low, medium, and high, as \
                          the model names them. Empty, the model's own default applies.",
            ..Choice::default()
        }],
        fields: vec![Choice {
            name: "context_window",
            kind: Type::Number,
            default: Some(json!(0)),
            description: "How many tokens the model's context holds, which the plan's list of \
                          models does not say; 0 when it is not known",
            ..Choice::default()
        }],
        functions: vec![
            Function {
                name: "models",
                description: "List the models your ChatGPT plan can use".into(),
                ..Function::default()
            },
            Function {
                name: "login",
                description: "Sign in with ChatGPT, so requests use your ChatGPT plan".into(),
                ..Function::default()
            },
            Function {
                name: "logout",
                description: "Sign out of ChatGPT".into(),
                confirm: "This signs rumbo out of ChatGPT on this computer, and requests stop \
                          using your plan until you sign in again.",
                ..Function::default()
            },
            Function {
                name: "account",
                description: "Say which ChatGPT account requests use, and where to manage its \
                              usage"
                    .into(),
                ..Function::default()
            },
        ],
    }
}
