use std::sync::Arc;

use async_trait::async_trait;
use rumbo_core::{Tool, Work};
use rumbo_jsonrpc::{self as jsonrpc, Failure};
use rumbo_provider::Dialog;
use serde_json::value::RawValue;

use crate::wire::Called;

/// What the host does for an extension while it answers a request. What it
/// can do depends on the request: a function is in no run, so it has no
/// tools of rumbo's, and nobody is there to talk with while a section is
/// said.
#[async_trait]
pub(crate) trait Host: Send + Sync {
    /// Shows the person what the extension says.
    fn say(&self, _text: &str) {}

    /// Asks the person, and waits for what they type.
    async fn ask(&self, _question: &str, _secret: bool) -> Result<String, Failure> {
        Err(failure(jsonrpc::INTERNAL, "there is no one to ask"))
    }

    /// Runs one of rumbo's own tools.
    async fn call(&self, _name: &str, _args: Option<&RawValue>) -> Result<Called, Failure> {
        Err(failure(
            jsonrpc::INVALID_PARAMS,
            "rumbo's tools are called from inside a call, which this is not",
        ))
    }
}

pub(crate) fn failure(code: i64, message: impl Into<String>) -> Failure {
    Failure {
        code,
        message: message.into(),
    }
}

/// A request in which the extension can ask for nothing.
pub(crate) struct Nothing;

impl Host for Nothing {}

/// A function the person called, which talks with them.
pub(crate) struct InFunction(pub Arc<dyn Dialog>);

#[async_trait]
impl Host for InFunction {
    fn say(&self, text: &str) {
        self.0.say(text);
    }

    async fn ask(&self, question: &str, secret: bool) -> Result<String, Failure> {
        self.0
            .ask(question, secret)
            .await
            .map_err(|why| failure(jsonrpc::INTERNAL, why))
    }
}

/// A call the model made, in a run.
pub(crate) struct InCall<'a> {
    pub work: &'a Work<'a>,
    /// The tools of rumbo's the run has, also those an extension took the
    /// place of.
    pub own: &'a [Arc<dyn Tool>],
}

#[async_trait]
impl Host for InCall<'_> {
    fn say(&self, text: &str) {
        self.work.person.tell(text);
    }

    async fn ask(&self, question: &str, secret: bool) -> Result<String, Failure> {
        self.work
            .person
            .ask(question, secret)
            .await
            .map_err(|why| failure(jsonrpc::INTERNAL, why))
    }

    /// The tool works where the call the extension is answering was made. A
    /// failure of the tool is a result, as it is for the model; a tool there
    /// is none of is the extension's mistake.
    async fn call(&self, name: &str, args: Option<&RawValue>) -> Result<Called, Failure> {
        let Some(tool) = self.own.iter().find(|tool| tool.def().name == name) else {
            let names: Vec<String> = self.own.iter().map(|tool| tool.def().name).collect();

            return Err(failure(
                jsonrpc::INVALID_PARAMS,
                format!(
                    "rumbo has no tool {name:?} in this run; it has {}",
                    names.join(", ")
                ),
            ));
        };

        let args = args.map_or("{}", RawValue::get);

        Ok(match tool.run(self.work, args).await {
            Ok(output) => Called {
                text: output.text,
                images: output.images,
                is_error: false,
            },
            Err(error) => Called {
                text: error.to_string(),
                is_error: true,
                ..Called::default()
            },
        })
    }
}
