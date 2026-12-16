mod connection;
mod oauth;
mod remote;
mod stdio;
mod tools;

use std::sync::Arc;

use async_trait::async_trait;
use rumbo_serve::{
    Caller, Extension, Failure, Given,
    wire::{Call, Called, Declared, Function},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::Place;
use connection::Connection;
use tools::Tools;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    url: String,
    token_env: String,
    client_id: String,
    prefix: String,
    tools: String,
}

pub struct Adapter {
    connection: Arc<Connection>,
    tools: Tools,
    name: String,
}

impl Adapter {
    pub async fn start(
        place: &Place,
        command: &[String],
        given: Given,
    ) -> Result<(Self, Declared), Failure> {
        let config: Config = rumbo_serve::configuration(given.config)?;
        let connection = Arc::new(Connection::start(place, command, &config)?);
        let mut adapter = Self {
            connection,
            name: given.name,
            tools: Tools::default(),
        };

        match adapter.initialize(place, &config).await {
            Ok(declared) => Ok((adapter, declared)),
            Err(error) => {
                adapter.close().await;
                Err(error)
            }
        }
    }

    async fn initialize(&mut self, place: &Place, config: &Config) -> Result<Declared, Failure> {
        let params = json!({"protocolVersion":"2025-06-18", "capabilities":{},
            "clientInfo":{"name":"rumbo", "version":env!("CARGO_PKG_VERSION")}});
        let hello = self.connection.request("initialize", params).await;

        if hello.is_err() && self.connection.needs_login() {
            (place.diagnostics)(&format!(
                "Not signed in; /{}-login signs in to the MCP server to get its tools",
                self.name
            ));
            return Ok(Declared {
                name: self.name.clone(),
                tools: vec![],
                functions: vec![Function {
                    name: "login",
                    description: "Sign in to the MCP server in your browser".into(),
                    ..Function::default()
                }],
            });
        }

        let hello = hello.map_err(|error| error.of("the MCP server did not initialize"))?;
        self.connection
            .initialized(hello["protocolVersion"].as_str())
            .await?;
        let name = hello["serverInfo"]["name"]
            .as_str()
            .unwrap_or(&self.name)
            .to_string();
        let (tools, declared) = Tools::list(&self.connection, config).await?;
        self.tools = tools;

        let mut functions = vec![Function {
            name: "tools",
            description: "List the tools the server offers".into(),
            lists: true,
            ..Function::default()
        }];
        if let Some(auth) = self.connection.oauth()
            && auth.grant()?.is_some()
        {
            functions.push(Function {
                name: "logout",
                description: "Forget the MCP server sign-in".into(),
                confirm: "This removes the saved sign-in for this server.",
                ..Function::default()
            });
        }

        Ok(Declared {
            name,
            tools: declared,
            functions,
        })
    }
}

#[async_trait]
impl Extension for Adapter {
    async fn call(&self, call: Call, caller: &Caller) -> Result<Called, Failure> {
        let params = self.tools.arguments(call)?;
        let answer = self.connection.request("tools/call", params).await;

        if answer.is_err() && self.connection.needs_login() {
            caller.changed();
            return Err(Failure::new(format!(
                "The MCP server needs a new sign-in; ask the user to run /{}-login",
                self.name
            )));
        }

        tools::result(answer?)
    }

    async fn invoke(
        &self,
        name: &str,
        _: Option<Value>,
        caller: &Caller,
    ) -> Result<Value, Failure> {
        let message = match (name, self.connection.oauth()) {
            ("tools", _) if !self.connection.needs_login() => return Ok(json!(self.tools.listed)),
            ("login", Some(auth)) if self.connection.needs_login() => {
                auth.login(caller).await?;
                "Signed in. The server's tools will be available from the next run."
            }
            ("logout", Some(auth)) if auth.grant()?.is_some() => {
                auth.logout().await?;
                "Signed out. The server's tools will be gone from the next run."
            }
            _ => return Err(Failure::new(format!("there is no function {name:?}"))),
        };
        caller.changed();
        Ok(json!(message))
    }

    async fn over(&self) -> Failure {
        self.connection.over().await
    }

    async fn close(&self) {
        self.connection.close().await;
    }
}
