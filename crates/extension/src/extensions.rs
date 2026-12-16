use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rumbo_core::ToolDef;
use rumbo_provider::{Dialog, Function};
use serde::Serialize;
use serde_json::Value;
use serde_json::value::RawValue;

use crate::connection::ExtensionError;
use crate::host::InFunction;
use crate::offers::{Offers, Own};
use crate::process::Process;

/// Is told what an extension has to say to the person, a line at a time,
/// with the name of the extension.
pub type Named = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// Bounds a text that goes to the model.
pub(crate) type Clip = Box<dyn Fn(&str) -> String + Send + Sync>;

/// An extension as it is started.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Program {
    /// What the user registered it as.
    pub name: String,
    pub command: Vec<String>,
    /// What the user chose for it, whose meaning is its own.
    pub config: Option<Value>,
    /// The tools of rumbo's own the user has it take the place of.
    pub replaces: Vec<String>,
}

/// The extensions of a harness: a process each, started when a run first
/// needs it and kept from one run to the next.
pub struct Extensions {
    diagnostics: Named,
    pub(crate) clip: Clip,
    /// Held while extensions start and stop, which takes a while. What they
    /// are asked meanwhile goes to those that run.
    changing: tokio::sync::Mutex<()>,
    running: Mutex<BTreeMap<String, Running>>,
}

/// An extension's process, and what it was started from.
#[derive(Clone)]
struct Running {
    program: Program,
    process: Arc<Process>,
}

impl Extensions {
    /// Extensions, with none started. What they write to their stderr goes
    /// to `diagnostics`, and the text of what they give the model through
    /// `clip`.
    pub fn new(
        diagnostics: Named,
        clip: impl Fn(&str) -> String + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            diagnostics,
            clip: Box::new(clip),
            changing: tokio::sync::Mutex::default(),
            running: Mutex::default(),
        })
    }

    /// What `programs` give a run that has `own` of rumbo's. The extensions
    /// that do not run as they are given are started, and those no longer
    /// among them are stopped.
    ///
    /// One that does not start, or declares what the model cannot be given,
    /// fails all of it, saying which: a run with some of the tools missing
    /// would be one the person did not ask for.
    pub async fn start(
        self: &Arc<Self>,
        mut programs: Vec<Program>,
        own: Own,
    ) -> Result<Offers, ExtensionError> {
        let _changing = self.changing.lock().await;

        // The order does not change while the extensions are the same, so
        // what is declared to the model does not either.
        programs.sort_by(|one, other| one.name.cmp(&other.name));

        let gone: Vec<Running> = self
            .running()
            .extract_if(.., |name, _| {
                programs.iter().all(|program| program.name != *name)
            })
            .map(|(_, running)| running)
            .collect();

        stop(&gone).await;

        let mut offers = Offers::new(self.clone(), own);

        for program in programs {
            let process = self
                .started(&program, |process| !process.exited() && !process.is_stale())
                .await
                .map_err(|error| ExtensionError(format!("extension {}: {error}", program.name)))?;

            offers.add(&program, process.declared())?;
        }

        Ok(offers)
    }

    /// Starts those of `programs` that do not run, and leaves the others as
    /// they are, also those that changed: it is for while a run works with
    /// them, which keeps what it started with.
    pub async fn start_missing(&self, programs: &[Program]) -> Result<(), ExtensionError> {
        let _changing = self.changing.lock().await;

        for program in programs {
            let known = self.running().get(&program.name).cloned();

            if known.is_some_and(|known| !known.process.exited()) {
                continue;
            }

            self.started(program, |process| !process.exited())
                .await
                .map_err(|error| ExtensionError(format!("extension {}: {error}", program.name)))?;
        }

        Ok(())
    }

    /// The process of `program`: the one that runs, when it was started from
    /// the same and `fit` says it will do, or a new one in its place. The
    /// caller holds `changing`.
    async fn started(
        &self,
        program: &Program,
        fit: impl Fn(&Process) -> bool,
    ) -> Result<Arc<Process>, ExtensionError> {
        let known = self.running().get(&program.name).cloned();

        if let Some(known) = known {
            let same =
                known.program.command == program.command && known.program.config == program.config;

            if same && fit(&known.process) {
                return Ok(known.process);
            }

            // The old one goes first: the two may want the same thing, such
            // as a port.
            self.running().remove(&program.name);
            stop(&[known]).await;
        }

        let name = program.name.clone();
        let told = self.diagnostics.clone();

        let process = Process::start(program, Arc::new(move |line: &str| told(&name, line)));
        let process = Arc::new(process.await?);

        let running = Running {
            program: program.clone(),
            process: process.clone(),
        };

        self.running().insert(program.name.clone(), running);

        Ok(process)
    }

    /// The process what is asked of the extension `name` goes to, started
    /// again when it died. One that only said it changed goes on until the
    /// next run, since the tools of this one are those it declared.
    pub(crate) async fn process(&self, name: &str) -> Result<Arc<Process>, ExtensionError> {
        let running = || {
            let running = self.running().get(name).cloned();

            running.ok_or_else(|| {
                ExtensionError(format!(
                    "the extension {name} is no longer registered, so its tools are gone"
                ))
            })
        };

        let now = running()?;

        if !now.process.exited() {
            return Ok(now.process);
        }

        let _changing = self.changing.lock().await;
        let now = running()?;

        self.started(&now.program, |process| !process.exited())
            .await
            .map_err(|error| ExtensionError(format!("the extension {name}: {error}")))
    }

    /// The functions of the extensions that run and have any, by extension.
    pub fn functions(&self) -> Vec<(String, Vec<Function>)> {
        self.running()
            .iter()
            .map(|(name, running)| (name.clone(), running.process.declared().functions.clone()))
            .filter(|(_, functions)| !functions.is_empty())
            .collect()
    }

    /// Calls a function of the extension `name`, which talks with the person
    /// through `dialog` while it works, and returns what it answers, unread.
    /// Dropping the future gives it up.
    pub async fn invoke(
        &self,
        name: &str,
        function: &str,
        params: Option<&RawValue>,
        dialog: Arc<dyn Dialog>,
    ) -> Result<Box<RawValue>, ExtensionError> {
        let process = self.process(name).await?;

        process.invoke(function, params, &InFunction(dialog)).await
    }

    /// Tells an event to the extensions that run and asked for those of its
    /// `kind`. It does not wait for them.
    pub fn tell(&self, kind: &str, event: &impl Serialize) {
        for running in self.running().values() {
            running.process.tell(kind, event);
        }
    }

    /// Tells the person something of the extension `name`.
    pub(crate) fn say(&self, name: &str, line: &str) {
        (self.diagnostics)(name, line);
    }

    /// The system's ids of the processes that run, by extension.
    pub fn pids(&self) -> Vec<(String, u32)> {
        self.running()
            .iter()
            .filter(|(_, running)| !running.process.exited())
            .map(|(name, running)| (name.clone(), running.process.pid()))
            .collect()
    }

    /// The tools and the sections the extension `name` declared, which is
    /// nothing when it does not run.
    pub fn declared(&self, name: &str) -> (Vec<ToolDef>, Vec<String>) {
        match self.running().get(name) {
            Some(running) => {
                let declared = running.process.declared();

                (declared.tools.clone(), declared.sections.clone())
            }
            None => Default::default(),
        }
    }

    /// Stops every extension.
    pub async fn close(&self) {
        let _changing = self.changing.lock().await;
        let running = std::mem::take(&mut *self.running());

        stop(&running.into_values().collect::<Vec<_>>()).await;
    }

    fn running(&self) -> MutexGuard<'_, BTreeMap<String, Running>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Stops them all at once, and waits until they have gone.
async fn stop(running: &[Running]) {
    for each in running {
        each.process.leave();
    }

    for each in running {
        each.process.gone().await;
    }
}
