//! The provider of the Claude API, the Messages API of Anthropic.

mod answer;
mod options;
mod request;

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use reqwest::{Response, StatusCode};
use rumbo_http::{self as http, Events};
use rumbo_serve::wire::{Choice, Complete, Completed, Description, Function, Listed, Listing};
use rumbo_serve::{Caller, Failure, Hello, Provider};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Place;
use crate::config::{self, tokens};
use crate::server::{self, Kind, Server};
use answer::{Answer, joined};
use options::{EFFORTS, Options, THINKINGS};

const NAME: &str = "anthropic";

/// Where the API is when nothing says otherwise.
const ADDRESS: &str = "https://api.anthropic.com";

/// The version of the API whose shapes these are.
const VERSION: (&str, &str) = ("anthropic-version", "2026-10-21");

const MESSAGES: &str = "/v1/messages";
const MODELS: &str = "/v1/models";

/// How many times an answer that is paused goes on.
const MOST_PAUSES: usize = 10;

/// What the API says when something came before a thinking that is not what
/// the model thought about. Nothing but its words tells this failure.
const CHANGED: &str = "bound to a different conversation";

/// Its configuration. A key is never part of it.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Config {
    base_url: String,
    /// The region the requests are processed in. Empty, the one of the
    /// workspace.
    inference_geo: String,
    /// The options of the requests that choose no others.
    #[serde(flatten)]
    options: Options,
}

pub struct Anthropic {
    server: Server,
    config: Config,
    /// How many tokens the context of each model asked about holds, when
    /// the API says it.
    windows: Mutex<HashMap<String, Option<u64>>>,
    /// The models that did not take the thinking of a conversation back,
    /// which are asked to do without it from then on.
    forgetting: Mutex<HashSet<String>>,
}

impl Anthropic {
    pub fn start(place: &Place, given: Option<Value>) -> Result<(Self, Hello), Failure> {
        let config: Config = rumbo_serve::configuration(given)?;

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
            config,
            windows: Mutex::default(),
            forgetting: Mutex::default(),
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
            let page: Page = http::read(self.server.get(&path).await?).await?;

            listed
                .values
                .extend(page.data.into_iter().map(|model| Listing {
                    description: model.about(),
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

            http::read::<Model>(response).await
        };

        let window = match asked.await {
            Ok(model) => model.max_input_tokens,
            Err(failure) if failure.is_transient() => return None,
            Err(_) => None,
        };

        self.windows().insert(model.to_string(), window);

        window
    }

    fn windows(&self) -> MutexGuard<'_, HashMap<String, Option<u64>>> {
        self.windows.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn forgetting(&self) -> MutexGuard<'_, HashSet<String>> {
        self.forgetting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks for the answer to a conversation, and reads what the API says
    /// of it at once.
    async fn answer(
        &self,
        params: &Complete,
        options: &Options,
        caller: &Caller,
    ) -> Result<Answer, Failure> {
        let mut response = self.ask(params, options).await;

        // The tools or the instructions are not those the model thought
        // with, as when a session goes on with one more tool. The newest
        // models refuse the whole request for it.
        if let Err(failure) = &response
            && failure.to_string().contains(CHANGED)
        {
            self.forgetting().insert(params.model.clone());

            response = self.ask(params, options).await;
        }

        let mut events = Events::new(response?);
        let mut answer = Answer::default();

        while !answer.is_whole() {
            let data = events.next().await?.ok_or_else(|| {
                Failure::transient("the connection was closed before the answer ended")
            })?;

            answer.take(&data, caller)?;
        }

        Ok(answer)
    }

    async fn ask(&self, params: &Complete, options: &Options) -> Result<Response, Failure> {
        let forgets = self.forgetting().contains(&params.model);
        let request = request::of(params, options, &self.config.inference_geo, forgets)?;
        let previews = request.previews().map(|names| ("anthropic-beta", names));

        self.server
            .post(MESSAGES, http::written(&request)?, previews.as_slice())
            .await
    }
}

#[async_trait]
impl Provider for Anthropic {
    async fn complete(&self, mut params: Complete, caller: &Caller) -> Result<Completed, Failure> {
        let options = config::options(
            &self.config.options,
            params.options.as_ref(),
            &options::choices(),
        )?;

        let mut answer = self.answer(&params, &options, caller).await?;
        let mut is_paused = answer.is_paused();
        let mut completed = answer.completed();

        // The API rests after running many tools, and goes on when it has
        // back what it said until then.
        for _ in 0..MOST_PAUSES {
            if !is_paused {
                break;
            }

            params.messages.push(completed.message.clone());

            answer = self.answer(&params, &options, caller).await?;
            is_paused = answer.is_paused();
            completed = joined(completed, answer.completed());

            params.messages.pop();
        }

        Ok(Completed {
            context_window: self.window(&params.model).await,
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

/// What the API says of a model.
#[derive(Deserialize)]
struct Model {
    id: String,
    #[serde(default)]
    display_name: String,
    max_input_tokens: Option<u64>,
    max_tokens: Option<u64>,
    #[serde(default)]
    capabilities: Value,
    #[serde(default)]
    lifecycle: String,
    retires_at: Option<String>,
}

impl Model {
    /// What it takes, for a person to choose it and its options.
    fn about(&self) -> String {
        let taken = |of: &str, values: &[&str]| {
            let is_taken = |value: &&&str| {
                self.capabilities
                    .pointer(&format!("{of}/{value}/supported"))
                    .is_some_and(|supported| supported == true)
            };

            let values: Vec<&str> = values.iter().filter(is_taken).copied().collect();

            (!values.is_empty()).then(|| values.join(", "))
        };

        let retires = self.retires_at.as_deref().and_then(|at| at.get(..10));

        let said = [
            self.max_input_tokens
                .map(|most| format!("context {}", tokens(most))),
            self.max_tokens
                .map(|most| format!("answer {}", tokens(most))),
            taken("/effort", EFFORTS).map(|efforts| format!("effort {efforts}")),
            taken("/thinking/types", THINKINGS).map(|types| format!("thinking {types}")),
            (self.lifecycle == "deprecated").then(|| match retires {
                Some(day) => format!("deprecated, retires on {day}"),
                None => "deprecated".to_string(),
            }),
        ];

        said.into_iter().flatten().collect::<Vec<_>>().join("; ")
    }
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
        description: "List the models this account can use".into(),
        ..Function::default()
    };

    Description {
        model: Some(Choice {
            values: "models",
            description: "Claude model to use",
            ..Choice::default()
        }),
        options: options::choices(),
        fields: vec![
            Choice {
                name: "base_url",
                default: Some(json!("")),
                description: "The address of the Claude API; empty, ANTHROPIC_BASE_URL, or else \
                              Anthropic's own",
                ..Choice::default()
            },
            Choice {
                name: "inference_geo",
                default: Some(json!("")),
                description: "The region the requests are processed in, such as us or global; \
                              empty, the one your workspace says",
                ..Choice::default()
            },
        ],
        functions: [models].into_iter().chain(server::functions()).collect(),
    }
}
