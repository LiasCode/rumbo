use reqwest::redirect::Policy;
use reqwest::{Client, Method, Response, StatusCode};
use rumbo_credentials::Store;
use rumbo_http::{self as http, Overflows, Refused};
use rumbo_serve::wire::Function;
use rumbo_serve::{Caller, Failure};
use serde_json::Value;

use crate::Place;

/// A server that is reached with an API key, or without one when it asks
/// for none. The key comes from the environment, or else from what `login`
/// stored for the server. It is looked up for every request, so a login
/// made in another process of the provider applies at once.
pub struct Server {
    client: Client,
    place: Place,
    store: Store,
    kind: Kind,
    /// Where it is, without a `/` at the end: both ways to write an address
    /// have the same key.
    address: String,
}

/// What servers of a kind have in common.
pub struct Kind {
    /// The variables of the environment a key is read from, the first that
    /// is set.
    pub variables: Vec<String>,
    /// The path that lists the models, which takes a key that works and
    /// costs nothing.
    pub models: &'static str,
    /// A header every request carries.
    pub header: Option<(&'static str, &'static str)>,
    pub overflows: Overflows,
    /// What comes of a request without a key.
    pub without: &'static str,
}

/// The functions that have to do with the key, which [`Server::invoke`]
/// calls.
pub fn functions() -> [Function; 3] {
    [
        Function {
            name: "login",
            description: "Store an API key for this server, once it is checked to work".into(),
            ..Function::default()
        },
        Function {
            name: "logout",
            description: "Remove the API key login stored".into(),
            confirm: "This removes the API key that login stored for this server. A key in the \
                      environment is not touched.",
            ..Function::default()
        },
        Function {
            name: "account",
            description: "Say which key this provider uses, and where it comes from".into(),
            ..Function::default()
        },
    ]
}

impl Server {
    /// The server at `address`, whose keys are kept in the file of the
    /// provider called `name`.
    pub fn new(place: &Place, name: &str, address: &str, kind: Kind) -> Result<Self, Failure> {
        Ok(Self {
            client: http::client(Policy::default())?,
            place: place.clone(),
            store: Store::new(&place.credentials, name),
            kind,
            address: address.trim_end_matches('/').to_string(),
        })
    }

    pub async fn get(&self, path: &str) -> Result<Response, Failure> {
        self.send(Method::GET, path, None, &[], self.key()?.as_deref())
            .await
    }

    /// Sends `body`, which is JSON, with the headers it needs besides those
    /// of every request.
    pub async fn post(
        &self,
        path: &str,
        body: Vec<u8>,
        headers: &[(&str, String)],
    ) -> Result<Response, Failure> {
        let key = self.key()?;

        self.send(Method::POST, path, Some(body), headers, key.as_deref())
            .await
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        headers: &[(&str, String)],
        key: Option<&str>,
    ) -> Result<Response, Failure> {
        let mut request = self
            .client
            .request(method, format!("{}{path}", self.address));

        if let Some((name, value)) = self.kind.header {
            request = request.header(name, value);
        }

        for (name, value) in headers {
            request = request.header(*name, value);
        }

        if let Some(key) = key {
            request = request.bearer_auth(key);
        }

        if let Some(body) = body {
            request = request
                .header("content-type", "application/json")
                .body(body);
        }

        http::send(request).await.map_err(|refused| {
            let keyless =
                key.is_none() && matches!(refused, Refused::Said(StatusCode::UNAUTHORIZED, _));

            let failure = refused.failure(self.kind.overflows);

            if !keyless {
                return failure;
            }

            Failure::new(format!(
                "{failure}; no key was sent: set {}, or store one with login",
                self.variables()
            ))
        })
    }

    /// The variable that has a key in the environment, and the key.
    fn in_environment(&self) -> Option<(&str, String)> {
        self.kind
            .variables
            .iter()
            .find_map(|name| Some((name.as_str(), self.place.variable(name)?)))
    }

    fn stored(&self) -> Result<Option<String>, Failure> {
        self.store
            .api_key(&self.address)
            .map_err(|error| Failure::new(error.to_string()))
    }

    fn key(&self) -> Result<Option<String>, Failure> {
        match self.in_environment() {
            Some((_, key)) => Ok(Some(key)),
            None => self.stored(),
        }
    }

    fn variables(&self) -> String {
        self.kind.variables.join(" or ")
    }

    /// Calls the function `name`, when it is one of [`functions`].
    pub async fn invoke(&self, name: &str, caller: &Caller) -> Result<Value, Failure> {
        let said = match name {
            "login" => self.login(caller).await?,
            "logout" => self.logout()?,
            "account" => self.account()?,
            _ => return Err(Failure::new(format!("unknown function {name:?}"))),
        };

        Ok(said.into())
    }

    /// Asks for a key, checks that the server takes it, and stores it.
    async fn login(&self, caller: &Caller) -> Result<String, Failure> {
        let address = &self.address;
        let answer = caller.ask(&format!("API key for {address}:"), true).await?;
        let key = answer.trim();

        if key.is_empty() {
            return Err(Failure::new("no key was given; nothing changed"));
        }

        caller.say("checking the key");

        self.send(Method::GET, self.kind.models, None, &[], Some(key))
            .await
            .map_err(|failure| failure.of("the key was not stored"))?;

        self.store
            .hold()
            .and_then(|held| held.set_api_key(address, key))
            .map_err(|error| Failure::new(error.to_string()))?;

        let mut said = format!(
            "logged in to {address}; the key is kept in {}, which only you can read",
            self.store.path().display()
        );

        if let Some((name, _)) = self.in_environment() {
            said.push_str(&format!(
                ". {name} is set in the environment and still comes first"
            ));
        }

        Ok(said)
    }

    fn logout(&self) -> Result<String, Failure> {
        let address = &self.address;

        let removed = self
            .store
            .hold()
            .and_then(|held| held.remove_api_key(address))
            .map_err(|error| Failure::new(error.to_string()))?;

        Ok(if removed {
            format!("the key stored for {address} is removed")
        } else {
            format!("no key is stored for {address}")
        })
    }

    /// Says where the key of the next request comes from, without showing
    /// it.
    fn account(&self) -> Result<String, Failure> {
        let address = &self.address;

        Ok(match (self.in_environment(), self.stored()?) {
            (Some((name, _)), Some(_)) => format!(
                "{address}: using {name} from the environment, which comes before the key login \
                 stored"
            ),
            (Some((name, _)), None) => {
                format!("{address}: using {name} from the environment")
            }
            (None, Some(_)) => format!(
                "{address}: using the key login stored, in {}",
                self.store.path().display()
            ),
            (None, None) => format!(
                "{address}: no key in {}, or stored by login; {}",
                self.variables(),
                self.kind.without
            ),
        })
    }
}
