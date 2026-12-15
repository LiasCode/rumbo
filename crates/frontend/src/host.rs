use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use crate::run::Run;
use crate::wire::{Described, HostResult, RunParams};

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

/// What the host does for a front end. A failure is words for the person.
#[async_trait]
pub trait Host: Send + Sync {
    /// Accepts a run and returns the work to do, or says why the run cannot
    /// start. It is called as requests arrive, before the next one is read,
    /// so what it decides holds for the requests after it. The work reports
    /// to `run`, hears from it, and stops when it is cancelled.
    fn start(&self, params: RunParams, run: Arc<Run>) -> Result<Work, String>;

    /// Says what the provider offers and what is in force.
    async fn describe(&self) -> Result<Described, String>;

    /// Calls a function of the host, one of those it said it has when the
    /// connection opened.
    async fn function(&self, name: &str, params: Option<Value>) -> Result<HostResult, String>;
}
