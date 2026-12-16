use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use rumbo_provider::Dialog;
use serde_json::Value;
use serde_json::value::RawValue;

use crate::run::Run;
use crate::wire::{Described, History, HostResult, ProcessUse, RunParams};

/// The work of a run that was accepted, which ends when the run does.
pub type Work = Pin<Box<dyn Future<Output = Finished> + Send>>;

/// How the work of a run ended. A run that was cancelled is told as
/// cancelled whatever this says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    /// The session the run worked in, when there is one.
    pub session: Option<String>,
    /// Why the run failed, in words for the person, when it did.
    pub result: Result<(), String>,
}

/// A call of a function that is not the host's own, which the host passes on
/// without reading it.
#[derive(Debug, Clone)]
pub struct Invocation {
    pub owner: Owner,
    pub name: String,
    /// The arguments, as the front end wrote them.
    pub params: Option<Box<RawValue>>,
}

/// Whose function is called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Owner {
    /// The session's provider's.
    Provider,
    /// The extension's of this name.
    Extension(String),
}

/// What the host does for a front end. A failure is words for the person.
#[async_trait]
pub trait Host: Send + Sync {
    /// Accepts a run and returns the work to do, or says why the run cannot
    /// start. It is called as requests arrive, before the next one is read,
    /// so what it decides holds for the requests after it. The work reports
    /// to `run`, hears from it, and stops when it is cancelled.
    fn start(self: Arc<Self>, params: RunParams, run: Arc<Run>) -> Result<Work, String>;

    /// Says what the provider offers and what is in force.
    async fn describe(&self) -> Result<Described, String>;

    /// Calls a function of the host, one of those it said it has when the
    /// connection opened.
    async fn function(&self, name: &str, params: Option<Value>) -> Result<HostResult, String>;

    /// Calls a function of the provider, or of an extension, and returns what
    /// it answers, unread. It talks with the person through `dialog`, and
    /// takes as long as they do: the future is dropped when the front end
    /// gives it up.
    async fn invoke(
        &self,
        call: Invocation,
        dialog: Arc<dyn Dialog>,
    ) -> Result<Box<RawValue>, String>;

    /// Whether the function `name` of the host can take long, as one that
    /// asks a provider does. It is then answered in the background, where a
    /// cancel reaches it; any other is answered before the next request is
    /// read, so what it changes holds for the requests after it.
    fn slow(&self, _name: &str) -> bool {
        false
    }

    /// Says which processes the host has running, and what each uses of the
    /// machine. It is answered in the background.
    async fn processes(&self) -> Result<Vec<ProcessUse>, String> {
        Err("this host does not say what its processes use".to_string())
    }

    /// Tells what the host's session holds, or nothing when the host keeps
    /// no history. It is answered before the next request is read, so a
    /// front end that asks for it before a run gets it whole.
    fn history(&self) -> Option<Result<History, String>> {
        None
    }

    /// Tells what the person asked in the sessions of the host's
    /// directory, most recent first and each once, or nothing when the
    /// host keeps none of it.
    fn recall(&self) -> Option<Result<Vec<String>, String>> {
        None
    }
}
