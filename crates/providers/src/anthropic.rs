//! The provider of the Claude API, the Messages API of Anthropic.

mod answer;
mod request;

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use reqwest::StatusCode;
use rumbo_serve::wire::{
    Choice, Complete, Completed, Description, Function, Kind as Type, Listed, Listing,
};
use rumbo_serve::{Caller, Failure, Hello, Provider};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Place;
use crate::config;
use crate::http::Events;
use crate::server::{self, Kind, Server};
use answer::Answer;

const NAME: &str = "anthropic";

/// Where the API is when nothing says otherwise.
const ADDRESS: &str = "https://api.anthropic.com";

/// The version of the API whose shapes these are.
const VERSION: (&str, &str) = ("anthropic-version", "2026-10-21");

const MESSAGES: &str = "/v1/messages";
const MODELS: &str = "/v1/models";

/// Its configuration. A key is never part of it.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Config {
    base_url: String,
    /// The effort of the requests that choose none. Empty, the model's own
    /// applies.
    effort: String,
}

pub struct Anthropic {
    server: Server,
    effort: String,
    /// How many tokens the context of each model asked about holds, when
    /// the API says it.
    windows: Mutex<HashMap<String, Option<u64>>>,
}

impl Anthropic {
    pub fn start(place: &Place, given: Option<Value>) -> Result<(Self, Hello), Failure> {
        let config: Config = config::configuration(given)?;

        let address = Some(config.base_url.clone())
            .filter(|address| !address.is_empty())
            .or_else(|| place.variable("ANTHROPIC_BASE_URL"))
            .unwrap_or_else(|| ADDRESS.to_string());

        let kind = Kind {
            variables: ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"]
                .map(String::from)
                .to_vec(),
            models: "/v1/models?limit=1",
            header: Some(VERSION),
            overflows,
            without: "requests go without one, which Anthropic's own server refuses",
        };

        let hello = Hello {
            name: NAME,
            config: json!(config),
            description: description(),
        };

        let provider = Self {
            server: Server::new(place, NAME, &address, kind)?,
            effort: config.effort,
            windows: Mutex::default(),
        };

        Ok((provider, hello))
    }

    async fn models(&self) -> Result<Listed, Failure> {
        #[derive(Deserialize)]
        struct Page {
            data: Vec<Model>,
            #[serde(default)]
            has_more: bool,
            last_id: Option<String>,
        }

        let mut listed = Listed::default();
        let mut path = format!("{MODELS}?limit=1000");

        loop {
            let page: Page = read(self.server.get(&path).await?).await?;

            listed
                .values
                .extend(page.data.into_iter().map(|model| Listing {
                    value: model.id,
                    label: model.display_name,
                }));

            match page.last_id {
                Some(last) if page.has_more => {
                    path = format!("{MODELS}?limit=1000&after_id={last}");
                }
                _ => return Ok(listed),
            }
        }
    }

    /// How many tokens the context of `model` holds, asking the API once.
    /// Without it the host works to a limit of its own.
    async fn window(&self, model: &str) -> Option<u64> {
        if let Some(known) = self.windows().get(model) {
            return *known;
        }

        let asked = async {
            let response = self.server.get(&format!("{MODELS}/{model}")).await?;

            read::<Model>(response).await
        };

        let window = match asked.await {
            Ok(model) => model.max_input_tokens,
            Err(failure) if failure.is_transient() => return None,
            Err(_) => None,
        };

        self.windows().insert(model.to_string(), window);

        window
    }

    fn windows(&self) -> std::sync::MutexGuard<'_, HashMap<String, Option<u64>>> {
        self.windows.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl Provider for Anthropic {
    async fn complete(&self, params: Complete, caller: &Caller) -> Result<Completed, Failure> {
        let effort = config::effort(params.options.as_ref(), &self.effort)?;
        let request = request::of(&params, effort.as_deref());
        let response = self.server.post(MESSAGES, &request).await?;

        let mut events = Events::new(response);
        let mut answer = Answer::default();

        while !answer.is_whole() {
            let data = events.next().await?.ok_or_else(|| {
                Failure::transient("the connection was closed before the answer ended")
            })?;

            answer.take(&data, caller)?;
        }

        Ok(Completed {
            context_window: self.window(&params.model).await,
            ..answer.completed()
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
            name => self.server.invoke(name, caller).await,
        }
    }
}

/// What the API says of a model.
#[derive(Deserialize)]
struct Model {
    id: String,
    #[serde(default)]
    display_name: String,
    max_input_tokens: Option<u64>,
}

async fn read<T: serde::de::DeserializeOwned>(response: reqwest::Response) -> Result<T, Failure> {
    let said = response
        .text()
        .await
        .map_err(|error| Failure::transient(error.to_string()))?;

    serde_json::from_str(&said)
        .map_err(|error| Failure::new(format!("the server's answer is not the API's: {error}")))
}

/// The API has no code of its own for a prompt that does not fit, so its
/// message is what tells it from other requests it does not take.
fn overflows(status: StatusCode, said: &str) -> bool {
    status == StatusCode::PAYLOAD_TOO_LARGE
        || (status == StatusCode::BAD_REQUEST && said.contains("prompt is too long"))
}

fn description() -> Description {
    let models = Function {
        name: "models",
        description: "List the models this account can use",
        ..Function::default()
    };

    Description {
        model: Some(Choice {
            values: "models",
            description: "Claude model to use",
            ..Choice::default()
        }),
        options: vec![Choice {
            name: "effort",
            accepted: &["low", "medium", "high", "xhigh", "max"],
            default: Some(json!("")),
            description: "How much the model thinks and how thorough it is. Empty, the model's \
                          own default applies.",
            ..Choice::default()
        }],
        fields: vec![Choice {
            name: "base_url",
            kind: Type::String,
            default: Some(json!("")),
            description: "The address of the Claude API; empty, ANTHROPIC_BASE_URL, or else \
                          Anthropic's own",
            ..Choice::default()
        }],
        functions: [models].into_iter().chain(server::functions()).collect(),
    }
}
