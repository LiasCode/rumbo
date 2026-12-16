//! A host for one front end, which is all it takes to give the loop of the
//! core someone to work for:
//!
//!     cargo run -p rumbo-frontend --example host -- <model> <provider command...>
//!
//! It speaks the Agent Frontend Protocol (docs/frontend-protocol.md) on its
//! stdin and stdout, so the front end is whatever starts it. The provider
//! is any program that speaks the Agent Provider Protocol
//! (docs/protocol.md), and the model works in the current directory.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use rumbo_core::tools::Tools;
use rumbo_core::{Conversation, Loop, SYSTEM_PROMPT, Said, Tool};
use rumbo_frontend::{
    Attached, Connection, Described, Finished, Handle, Host, HostResult, Invocation, Owner, Run,
    RunParams, SOURCE_PROVIDER, State, Work,
};
use rumbo_provider::{Dialog, Function, Pool, ProviderModel, RETRY_WAITS};
use serde_json::Value;
use serde_json::value::RawValue;
use tokio::sync::Mutex;

/// What this host does for its front end. It keeps the conversation while
/// it lives, so each run goes on from the one before.
struct Example {
    handle: Handle,
    provider: Arc<Pool>,
    tools: Vec<Arc<dyn Tool>>,
    model: String,
    dir: PathBuf,
    conversation: Arc<Mutex<Conversation>>,
}

impl Example {
    fn state(&self) -> State {
        State {
            dir: self.dir.display().to_string(),
            provider: "example".to_string(),
            model: self.model.clone(),
            ..State::default()
        }
    }
}

#[async_trait]
impl Host for Example {
    /// A run is the loop of the core with the run as the one it reports to
    /// and hears from, and a model that reports to it what each request
    /// cost.
    fn start(self: Arc<Self>, params: RunParams, run: Arc<Run>) -> Result<Work, String> {
        if params.resume {
            return Err("this host keeps no session, so it has no run to continue".to_string());
        }

        let model = ProviderModel {
            provider: self.provider.clone(),
            model: Some(params.model)
                .filter(|model| !model.is_empty())
                .unwrap_or_else(|| self.model.clone()),
            options: params.options,
            max_tokens: None,
            retry_waits: RETRY_WAITS.to_vec(),
            listener: run.clone(),
        };

        let agent_loop = Loop {
            model: Arc::new(model),
            tools: self.tools.clone(),
            system: SYSTEM_PROMPT.to_string(),
            dir: self.dir.clone(),
            observer: run.clone(),
            inbox: Some(run.clone()),
            asker: Some(run.clone()),
            compactor: None,
            max_turns: None,
        };

        let conversation = self.conversation.clone();

        Ok(Box::pin(async move {
            let mut conversation = conversation.lock().await;

            // The model is told the paths of the files, not what they hold.
            conversation.say(Said {
                text: params.objective,
                files: params.files,
                ..Said::default()
            });

            let ended = agent_loop.run(&mut conversation, run.cancel()).await;

            Finished {
                session: None,
                result: ended.map_err(|error| error.to_string()),
            }
        }))
    }

    /// The provider says what it offers when it starts.
    async fn describe(&self) -> Result<Described, String> {
        self.provider
            .ready()
            .await
            .map_err(|error| error.to_string())?;

        Ok(Described {
            extensions: Vec::new(),
            provider: "example".to_string(),
            model: self.model.clone(),
            options: None,
            offers: self.provider.description().unwrap_or_default(),
        })
    }

    /// What the provider's function says and asks goes to the front end.
    async fn invoke(
        &self,
        call: Invocation,
        dialog: Arc<dyn Dialog>,
    ) -> Result<Box<RawValue>, String> {
        if call.owner != Owner::Provider {
            return Err("this host has no extensions".to_string());
        }

        self.provider
            .invoke(&call.name, call.params.as_deref(), dialog)
            .await
            .map_err(|error| error.to_string())
    }

    async fn function(&self, name: &str, _params: Option<Value>) -> Result<HostResult, String> {
        if name != "quit" {
            return Err(format!("the host has no function {name}"));
        }

        self.handle.stop();

        Ok(HostResult {
            text: "bye".to_string(),
            state: self.state(),
            ..HostResult::default()
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);

    let Some(model) = args.next() else {
        return Err("usage: serve <model> <provider command...>".into());
    };

    let dir = std::env::current_dir()?;

    // The host speaks first: it tells the front end what it is attached to
    // and what it can be asked itself.
    let attached = Attached {
        dir: dir.display().to_string(),
        provider: "example".to_string(),
        model: model.clone(),
        functions: vec![Function {
            name: "quit".to_string(),
            description: "Stop the provider and end the host".to_string(),
            group: "system".to_string(),
            ..Function::default()
        }],
        ..Attached::default()
    };

    let connection = Connection::open(tokio::io::stdin(), tokio::io::stdout(), &attached).await?;
    let handle = connection.handle();

    // The provider's diagnostics are for the person, so they are events:
    // the host itself never writes to a terminal.
    let diagnostics = handle.clone();

    let provider = Arc::new(Pool::new(
        args.collect(),
        None,
        Arc::new(move |line: &str| diagnostics.log(SOURCE_PROVIDER, line)),
    ));

    let tools = Tools::new();

    let host = Example {
        handle,
        provider: provider.clone(),
        tools: tools.all(),
        model,
        dir,
        conversation: Arc::default(),
    };

    // It ends when the front end closes the connection or asks to quit.
    let served = connection.serve(Arc::new(host)).await;

    provider.close().await;
    tools.close();

    Ok(served?)
}
