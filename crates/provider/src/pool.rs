use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use rumbo_core::OnText;
use rumbo_procgroup::Diagnostics;
use serde_json::Value;
use serde_json::value::RawValue;

use crate::process::Process;
use crate::provider::{CompleteParams, Completion, Dialog, Provider, ProviderError};
use crate::wire::{Description, Listing};

/// A provider made of provider processes, started as requests need them. A
/// process answers one request at a time, so each request takes one that no
/// other request is using, or starts one. Any process can answer any
/// request, since every request carries the whole conversation, and one
/// that died is replaced by the next request.
pub struct Pool {
    command: Vec<String>,
    config: Option<Value>,
    diagnostics: Diagnostics,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The processes no request is using.
    idle: Vec<Process>,
    closed: bool,
    /// The system's ids of the processes there are, idle or not.
    pids: Vec<u32>,
    /// What the first process said of the provider.
    said: Option<Said>,
}

impl State {
    /// Leaves out a process that is let go: the system can give its id to
    /// another.
    fn forget(&mut self, process: &Process) {
        self.pids.retain(|pid| *pid != process.pid());
    }
}

struct Said {
    description: Description,
    config: Option<Value>,
}

impl Pool {
    /// A pool of processes started from `command` with `config`. None
    /// starts until a request needs it.
    pub fn new(command: Vec<String>, config: Option<Value>, diagnostics: Diagnostics) -> Self {
        Self {
            command,
            config,
            diagnostics,
            state: Mutex::default(),
        }
    }

    /// Starts a process if none is idle, so a provider that cannot start
    /// fails before any work depends on it.
    pub async fn ready(&self) -> Result<(), ProviderError> {
        self.take().await.map(drop)
    }

    /// What the provider said can be chosen and asked of it. There is none
    /// until a process has started, which [`Pool::ready`] makes sure of.
    pub fn description(&self) -> Option<Description> {
        let state = self.state();

        state.said.as_ref().map(|said| said.description.clone())
    }

    /// The configuration the provider said is in force. There is none until
    /// a process has started, and when the provider says nothing of it.
    pub fn config(&self) -> Option<Value> {
        let state = self.state();

        state.said.as_ref().and_then(|said| said.config.clone())
    }

    /// Calls a function of the provider that lists the values of something,
    /// as [`Process::list`] does.
    pub async fn list(&self, name: &str) -> Result<Vec<Listing>, ProviderError> {
        let lease = self.take().await?;

        lease.process().list(name).await
    }

    /// Calls a function of the provider, as [`Process::invoke`] does. One
    /// that takes as long as a person does holds up nothing else: what is
    /// asked meanwhile is asked of another process.
    pub async fn invoke(
        &self,
        name: &str,
        params: Option<&RawValue>,
        dialog: Arc<dyn Dialog>,
    ) -> Result<Box<RawValue>, ProviderError> {
        let lease = self.take().await?;

        lease.process().invoke(name, params, dialog).await
    }

    /// The system's ids of the provider's processes.
    pub fn pids(&self) -> Vec<u32> {
        self.state().pids.clone()
    }

    /// Stops the idle processes now, and the busy ones when their request
    /// ends.
    pub async fn close(&self) {
        let idle = {
            let mut state = self.state();

            state.closed = true;
            state.pids.clear();

            std::mem::take(&mut state.idle)
        };

        for process in idle {
            process.close().await;
        }
    }

    /// Hands out an idle process, or starts one when none is idle.
    async fn take(&self) -> Result<Lease<'_>, ProviderError> {
        if let Some(process) = self.idle()? {
            return Ok(Lease::of(self, process));
        }

        let process = Process::start(
            &self.command,
            self.config.as_ref(),
            self.diagnostics.clone(),
        )
        .await?;

        {
            let mut state = self.state();

            state.pids.push(process.pid());

            state.said.get_or_insert_with(|| Said {
                description: process.description().clone(),
                config: process.config().cloned(),
            });
        }

        Ok(Lease::of(self, process))
    }

    /// An idle process that is still there, if any. The ones that died
    /// while idle are dropped on the way.
    fn idle(&self) -> Result<Option<Process>, ProviderError> {
        let mut state = self.state();

        if state.closed {
            return Err(ProviderError::Failed(
                "the provider was stopped".to_string(),
            ));
        }

        while let Some(process) = state.idle.pop() {
            if !process.exited() {
                return Ok(Some(process));
            }

            state.forget(&process);
        }

        Ok(None)
    }

    /// Takes a process back once its request ends. One that exited, or
    /// whose pool was closed meanwhile, is let go instead, which stops it.
    fn give(&self, process: Process) {
        let mut state = self.state();

        if !state.closed && !process.exited() {
            state.idle.push(process);
        } else {
            state.forget(&process);
        }
    }

    /// Locks what a thread that panicked may have left locked: nothing here
    /// is left half changed by a panic.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl Provider for Pool {
    async fn complete(
        &self,
        params: CompleteParams<'_>,
        on_text: &mut OnText<'_>,
    ) -> Result<Completion, ProviderError> {
        let lease = self.take().await?;

        lease.process().complete(params, on_text).await
    }
}

/// A process a request is using, given back to the pool when the request
/// ends, however it ends.
struct Lease<'a> {
    pool: &'a Pool,
    process: Option<Process>,
}

impl<'a> Lease<'a> {
    fn of(pool: &'a Pool, process: Process) -> Self {
        Self {
            pool,
            process: Some(process),
        }
    }

    fn process(&self) -> &Process {
        match &self.process {
            Some(process) => process,
            None => unreachable!("a lease has its process until it is dropped"),
        }
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        if let Some(process) = self.process.take() {
            self.pool.give(process);
        }
    }
}
