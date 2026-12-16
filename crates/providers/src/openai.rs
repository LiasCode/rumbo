//! The provider of the servers that speak OpenAI's APIs: the Chat
//! Completions API, which is the one of most model servers, local and
//! hosted, and the Responses API, which OpenAI's own reasoning models need
//! to use tools with an effort.

mod chat;
mod responses;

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
use crate::server::{self, Kind, Server};
use responses::Responses;

const NAME: &str = "openai";

/// Where OpenAI's own API is.
const ADDRESS: &str = "https://api.openai.com/v1";

/// The variable its key is in, unless another is said.
const KEY: &str = "OPENAI_API_KEY";

const MODELS: &str = "/models";

/// Its configuration. A key is never part of it.
#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
struct Config {
    base_url: String,
    api_key_env: String,
    /// How many tokens the model's context holds, which these APIs do not
    /// say. 0 is not known.
    context_window: u64,
    /// The effort of the requests that choose none, as the model names it.
    /// Empty, none is sent.
    effort: String,
    api: Api,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            base_url: ADDRESS.to_string(),
            api_key_env: KEY.to_string(),
            context_window: 0,
            effort: String::new(),
            api: Api::Chat,
        }
    }
}

/// The API that is spoken.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", try_from = "String")]
enum Api {
    Chat,
    Responses,
}

impl TryFrom<String> for Api {
    type Error = String;

    /// An empty one is as if it were not said.
    fn try_from(name: String) -> Result<Self, String> {
        match name.as_str() {
            "" | "chat" => Ok(Self::Chat),
            "responses" => Ok(Self::Responses),
            _ => Err(format!("api is chat or responses, not {name:?}")),
        }
    }
}

pub struct OpenAi {
    server: Server,
    config: Config,
    responses: Responses,
}

impl OpenAi {
    pub fn start(place: &Place, given: Option<Value>) -> Result<(Self, Hello), Failure> {
        let config: Config = config::configuration(given)?;

        let kind = Kind {
            variables: vec![config.api_key_env.clone()],
            models: MODELS,
            header: None,
            overflows,
            without: "requests go without one, which many local servers accept",
        };

        let hello = Hello {
            name: NAME,
            config: json!(config),
            description: description(),
        };

        let provider = Self {
            server: Server::new(place, NAME, &config.base_url, kind)?,
            config,
            responses: Responses::default(),
        };

        Ok((provider, hello))
    }

    async fn models(&self) -> Result<Listed, Failure> {
        #[derive(Deserialize)]
        struct Models {
            data: Vec<Model>,
        }

        #[derive(Deserialize)]
        struct Model {
            id: String,
        }

        let said = self
            .server
            .get(MODELS)
            .await?
            .text()
            .await
            .map_err(|error| Failure::transient(error.to_string()))?;

        let models: Models = serde_json::from_str(&said)
            .map_err(|error| Failure::new(format!("the server's list of models: {error}")))?;

        let values = models.data.into_iter().map(|model| Listing {
            value: model.id,
            ..Listing::default()
        });

        Ok(Listed {
            values: values.collect(),
        })
    }
}

#[async_trait]
impl Provider for OpenAi {
    async fn complete(&self, params: Complete, caller: &Caller) -> Result<Completed, Failure> {
        let effort = config::effort(params.options.as_ref(), &self.config.effort)?;
        let effort = effort.as_deref();

        let completed = match self.config.api {
            Api::Chat => chat::complete(&self.server, &params, effort, caller).await?,
            Api::Responses => {
                self.responses
                    .complete(&self.server, &params, effort, caller)
                    .await?
            }
        };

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
            name => self.server.invoke(name, caller).await,
        }
    }
}

/// Servers say that a prompt does not fit in words of their own. These are
/// the ones of OpenAI and of the common local ones.
fn overflows(_: StatusCode, said: &str) -> bool {
    [
        "context_length_exceeded",
        "context length",
        "context window",
    ]
    .iter()
    .any(|words| said.contains(words))
}

/// A failure that came in an answer that had started, with the code the
/// API gives it.
fn failure(code: &str, message: &str) -> Failure {
    let said = match (code, message) {
        ("", message) => message.to_string(),
        (code, "") => code.to_string(),
        (code, message) => format!("{code}: {message}"),
    };

    match code {
        "rate_limit_exceeded" | "server_error" | "server_is_overloaded" => Failure::transient(said),
        "context_length_exceeded" => Failure::overflow(said),
        _ => Failure::new(said),
    }
}

fn description() -> Description {
    let models = Function {
        name: "models",
        description: "List the models the server offers",
        ..Function::default()
    };

    Description {
        model: Some(Choice {
            values: "models",
            description: "Model to use",
            ..Choice::default()
        }),
        // The efforts there are depend on the model, so they are not
        // listed: the server refuses one its model does not know.
        options: vec![Choice {
            name: "effort",
            default: Some(json!("")),
            description: "How much a reasoning model thinks. The values depend on the model, \
                          such as minimal, low, medium, and high. Empty, none is sent, and the \
                          model's own default applies.",
            ..Choice::default()
        }],
        fields: vec![
            Choice {
                name: "base_url",
                default: Some(json!(ADDRESS)),
                description: "The address of the server's API, up to where /chat/completions \
                              would follow, such as http://localhost:11434/v1",
                ..Choice::default()
            },
            Choice {
                name: "api",
                accepted: &["chat", "responses"],
                default: Some(json!("chat")),
                description: "The API it speaks: chat, Chat Completions, which most servers \
                              offer; or responses, OpenAI's Responses API, which its reasoning \
                              models need to use tools with an effort",
                ..Choice::default()
            },
            Choice {
                name: "api_key_env",
                default: Some(json!(KEY)),
                description: "The environment variable the API key is read from; without one \
                              there, the key login stored for this server is used",
                ..Choice::default()
            },
            Choice {
                name: "context_window",
                kind: Type::Number,
                default: Some(json!(0)),
                description: "How many tokens the model's context holds, which a server cannot \
                              say; 0 when it is not known",
                ..Choice::default()
            },
        ],
        functions: [models].into_iter().chain(server::functions()).collect(),
    }
}
