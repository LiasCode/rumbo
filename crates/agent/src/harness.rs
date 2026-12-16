use std::collections::HashMap;
use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use rumbo_core::tools::Tools;
use rumbo_core::{CancellationToken, Loop, SYSTEM_PROMPT};
use rumbo_extension::{Extensions, Offers, Own};
use rumbo_frontend::{
    Attached, Connection, Described, Finished, FrontendError, Handle, History, Host, HostResult,
    Invocation, Owner, ProcessRole, ProcessUse, Run, RunParams, SOURCE_EXTENSION, SOURCE_PROVIDER,
    State, Work,
};
use rumbo_provider::{Diagnostics, Dialog, ProviderError, ProviderModel, RETRY_WAITS};
use rumbo_session::{Ending, New, Recorder, Session, SessionError, Stamp, Store, System, history};
use serde_json::Value;
use serde_json::value::RawValue;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::ambient::{self, Places};
use crate::compaction::Summarizer;
use crate::configuration::{CONFIG_FILE, Configuration};
use crate::followers::Followers;
use crate::functions::{self, EXTENSION_RM, words};
use crate::options::{configured, over};
use crate::processes::{self, Started};
use crate::source::Source;
use crate::told;

/// How many of the things a person asked a front end is told, at most.
const RECALLED: usize = 1000;

/// The longest title a session is given from what its first run was asked.
const TITLE_CHARS: usize = 60;

/// What a harness is started with.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    /// The directory the sessions are kept under.
    pub data: PathBuf,
    /// The directory a new session works in, which is its root.
    pub dir: PathBuf,
    /// The directory of the user's own guide and skills, which apply to
    /// every session.
    pub user: Option<PathBuf>,
    /// The session to continue. Without one, the first run makes one.
    pub session: Option<String>,
    /// The provider the session uses, by its name.
    pub provider: String,
    /// The model the runs use unless they say otherwise. Empty when
    /// nothing chose one, which leaves it to the session that is
    /// continued, or to each run.
    pub model: String,
    /// The values chosen for the provider's options, as an object. `None`
    /// leaves them to the session that is continued, and an empty object
    /// says none is chosen.
    pub options: Option<Value>,
    /// Whether the session that is continued keeps the provider, the model,
    /// and the options of this start. Otherwise they are for this start
    /// alone. A new session always keeps its own.
    pub keep: bool,
    /// What the user already asked for, which the front end is to run.
    pub objective: Option<String>,
    /// Whether the user asked to continue the session's unfinished run.
    pub resume: bool,
    /// What the user chose for the front end, whose meaning is its own.
    pub frontend: Option<Value>,
    /// The process of the front end, when whoever starts the harness
    /// started it too.
    pub frontend_pid: Option<u32>,
}

/// Why a harness could not start, or ended badly.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Frontend(#[from] FrontendError),
}

/// Is the host of the front end that reads `writer` and writes `reader`,
/// until the front end closes the connection or asks the host to quit, or
/// `stop` is cancelled, which is how the system ends it. `configuration` is
/// what the user chose, with the providers the session can use.
pub async fn serve<R, W>(
    reader: R,
    writer: W,
    settings: Settings,
    stop: CancellationToken,
    configuration: Arc<dyn Configuration>,
) -> Result<(), Error>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let store = Store::new(&settings.data);

    // A session that is continued is this process's from the start, so a
    // front end is never attached to one that another process works in.
    let session = match &settings.session {
        Some(id) => Some(Arc::new(store.open(id)?)),
        None => None,
    };

    // A session keeps the directory it was started in, and what it uses,
    // unless this start chose otherwise. What it chose for one provider is
    // not for another.
    let info = session.as_ref().map(|session| session.info());

    let kept = info
        .as_ref()
        .filter(|info| info.provider.is_empty() || info.provider == settings.provider);

    let dir = info
        .as_ref()
        .map_or_else(|| settings.dir.clone(), |info| PathBuf::from(&info.dir));

    let model = match kept {
        Some(info) if settings.model.is_empty() => info.model.clone(),
        _ => settings.model.clone(),
    };

    let options = match kept {
        Some(info) if settings.options.is_none() => info.options.clone(),
        _ => settings.options.clone(),
    };

    let chosen = Chosen {
        provider: settings.provider,
        model,
        options: options.filter(|options| options.as_object().is_none_or(|set| !set.is_empty())),
    };

    if settings.keep
        && let Some(session) = &session
    {
        chosen.keep(session)?;
    }

    let attached = Attached {
        dir: dir.display().to_string(),
        session: info.as_ref().map(|info| info.id.clone()),
        title: info.as_ref().map(|info| info.title.clone()),
        provider: chosen.provider.clone(),
        model: chosen.model.clone(),
        objective: settings.objective.clone(),
        resume: settings.resume,
        config: settings.frontend.clone(),
        functions: functions::offered(),
    };

    let connection = Connection::open(reader, writer, &attached).await?;
    let handle = connection.handle();

    // What ends the harness from outside ends it as a front end that goes
    // away does: the run in progress is cancelled, and recorded as such.
    let ended = handle.clone();
    let stopping = stop.clone();

    let watch = tokio::spawn(async move {
        stopping.cancelled().await;
        ended.shutdown();
    });

    // The provider's diagnostics are for the person, so they are events:
    // the harness never writes to a terminal.
    let person = handle.clone();

    let diagnostics: Diagnostics = Arc::new(move |line: &str| person.log(SOURCE_PROVIDER, line));

    let tools = Arc::new(Tools::new());
    let person = handle.clone();
    let clipping = tools.clone();

    let extensions = Extensions::new(
        Arc::new(move |name: &str, line: &str| {
            person.log(SOURCE_EXTENSION, &format!("{name}: {line}"));
        }),
        move |text: &str| clipping.clip(text),
    );

    // An extension that asks is told what the front end is told, but for
    // what the extensions themselves print: one that printed what it heard
    // would be told without end.
    let listening = Arc::downgrade(&extensions);

    connection.follow(move |event| {
        if event.source() != Some(SOURCE_EXTENSION)
            && let Some(extensions) = listening.upgrade()
        {
            extensions.tell(event.kind(), event);
        }
    });

    let harness = Arc::new(Harness {
        handle,
        store,
        configuration,
        diagnostics,
        now: Mutex::new(Now {
            session,
            chosen,
            sources: HashMap::new(),
        }),
        busy: Arc::default(),
        setting: tokio::sync::Mutex::default(),
        tools,
        extensions,
        frontend_pid: settings.frontend_pid,
        dir,
        user: settings.user,
    });

    let served = connection.serve(harness.clone()).await;

    watch.abort();

    let sources = std::mem::take(&mut harness.now().sources);

    for source in sources.into_values() {
        source.close().await;
    }

    harness.extensions.close().await;
    harness.tools.close();

    Ok(served?)
}

/// What the harness does for its front end.
pub(crate) struct Harness {
    pub handle: Handle,
    pub store: Store,
    pub configuration: Arc<dyn Configuration>,
    /// Where what the providers write to their stderr goes.
    pub diagnostics: Diagnostics,
    now: Mutex<Now>,
    /// What works in the session, which is one thing at a time.
    busy: Arc<Mutex<Option<Busy>>>,
    /// Held while what is set for a provider or an extension changes: it is
    /// tried first, which takes a while, and two changes at once would each
    /// be tried without the other.
    pub setting: tokio::sync::Mutex<()>,
    /// Rumbo's own tools, with what they share, such as the processes the
    /// model left running.
    tools: Arc<Tools>,
    /// The extensions that give the runs more.
    pub extensions: Arc<Extensions>,
    frontend_pid: Option<u32>,
    pub dir: PathBuf,
    user: Option<PathBuf>,
}

/// What a person can change while the harness works, as it is now. A run
/// keeps what it started with.
pub(crate) struct Now {
    /// The session, once there is one: a new one is made by its first run.
    pub session: Option<Arc<Session>>,
    pub chosen: Chosen,
    /// The providers something was asked of, by name.
    sources: HashMap<String, Arc<dyn Source>>,
}

/// What the session uses: its provider, the model, and the values chosen
/// for the provider's options, as an object when there are any.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Chosen {
    pub provider: String,
    pub model: String,
    pub options: Option<Value>,
}

impl Chosen {
    /// Leaves it in `session`, which starts with it the next time.
    fn keep(&self, session: &Session) -> Result<(), SessionError> {
        session.choose(&self.provider, &self.model, self.options.as_ref())
    }
}

impl Now {
    /// Makes `chosen` what the session uses, and what it keeps. A new
    /// session keeps it when its first run makes it.
    pub fn choose(&mut self, chosen: Chosen) -> Result<(), String> {
        if let Some(session) = &self.session {
            chosen.keep(session).map_err(words)?;
        }

        self.chosen = chosen;
        self.prune();

        Ok(())
    }

    /// Lets go of the provider `name`, so the next that is asked something
    /// of it is started with what is set then.
    pub fn forget(&mut self, name: &str) {
        self.sources.remove(name);
    }

    /// Lets go of the providers the session does not use. One that is still
    /// working for something stops when that ends.
    fn prune(&mut self) {
        let used = &self.chosen.provider;

        self.sources.retain(|name, _| name == used);
    }
}

/// What can keep a session busy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Busy {
    Run,
    Compaction,
}

impl fmt::Display for Busy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Run => "a run",
            Self::Compaction => "a compaction",
        })
    }
}

/// Keeps the session busy until it is dropped, however the work ends.
pub(crate) struct Working(Arc<Mutex<Option<Busy>>>);

impl Drop for Working {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

impl Harness {
    /// What the session is busy with.
    pub fn busy(&self) -> Option<Busy> {
        *self.busy.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps the session busy with `work`, or says what it is busy with.
    pub fn occupy(&self, work: Busy) -> Result<Working, Busy> {
        let mut busy = self.busy.lock().unwrap_or_else(PoisonError::into_inner);

        match *busy {
            Some(other) => Err(other),
            None => {
                *busy = Some(work);

                Ok(Working(self.busy.clone()))
            }
        }
    }

    pub fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn state(&self) -> State {
        let now = self.now();
        let info = now.session.as_ref().map(|session| session.info());

        State {
            dir: self.dir.display().to_string(),
            session: info.as_ref().map(|info| info.id.clone()),
            title: info.map(|info| info.title),
            provider: now.chosen.provider.clone(),
            model: now.chosen.model.clone(),
        }
    }

    /// Where what the model is told without asking is looked for.
    pub fn places(&self) -> Result<Places, String> {
        Ok(Places {
            dir: self.dir.clone(),
            user: self.user.clone(),
            brought: self.configuration.skills()?,
        })
    }

    /// What every run has of rumbo's own, whatever the extensions give it.
    pub fn own(&self) -> Own {
        Own {
            tools: self.tools.all(),
            sections: ambient::names(),
        }
    }

    /// The provider called `name`, or the session's, with its name. The
    /// same one answers until the session uses another.
    pub fn source(&self, name: Option<&str>) -> Result<(String, Arc<dyn Source>), String> {
        let mut now = self.now();
        let name = name.unwrap_or(&now.chosen.provider).to_string();

        if let Some(source) = now.sources.get(&name) {
            return Ok((name, source.clone()));
        }

        let source = self
            .configuration
            .connect(&name, None, self.diagnostics.clone())?;

        now.sources.insert(name.clone(), source.clone());

        Ok((name, source))
    }

    /// The session a run works in: the harness's, or a new one, called by
    /// what its first run is asked. It keeps what was chosen for it, and
    /// not what the run chose for itself.
    fn session_for(&self, params: &RunParams) -> Result<Arc<Session>, SessionError> {
        let mut now = self.now();

        if let Some(session) = &now.session {
            return Ok(session.clone());
        }

        let made = Arc::new(self.store.create(New {
            dir: self.dir.display().to_string(),
            title: title(params),
            provider: now.chosen.provider.clone(),
            model: now.chosen.model.clone(),
            options: now.chosen.options.clone(),
        })?);

        now.session = Some(made.clone());

        Ok(made)
    }
}

#[async_trait]
impl Host for Harness {
    fn start(self: Arc<Self>, params: RunParams, run: Arc<Run>) -> Result<Work, String> {
        let (chosen, session) = {
            let now = self.now();

            (now.chosen.clone(), now.session.clone())
        };

        let model = Some(params.model.clone())
            .filter(|model| !model.is_empty())
            .unwrap_or(chosen.model);

        if model.is_empty() {
            return Err(
                "no model is chosen; choose one for the session with use, or give the run one \
                 with model"
                    .to_string(),
            );
        }

        let working = self.occupy(Busy::Run).map_err(|busy| {
            format!("the session is busy with {busy}; send the task when that ends")
        })?;

        // Refused now, not once the run is accepted: there is nothing of
        // such a run to tell.
        if params.resume {
            let unfinished = match &session {
                Some(session) => session.state().map_err(words)?.unfinished,
                None => false,
            };

            if !unfinished {
                return Err(SessionError::NothingToResume.to_string());
            }
        }

        let limits = self.configuration.limits()?;

        // What a run says of the options goes over those chosen, one
        // option at a time.
        let mut stamp = Stamp {
            provider: chosen.provider.clone(),
            model,
            options: over(chosen.options.as_ref(), params.options.as_ref()),
            max_tokens: limits.max_tokens,
        };

        let config = self.configuration.provider(&chosen.provider)?.config;
        let places = self.places()?;
        let programs = self.programs()?;
        let (_, provider) = self.source(Some(&chosen.provider))?;

        // Another provider that was only asked what it offers is done.
        self.now().prune();

        Ok(Box::pin(async move {
            let _working = working;

            // A run without all the tools the person gave it is none, so
            // nothing of it is kept.
            let failed = |why: String| {
                let session = self.now().session.clone();

                Finished {
                    session: session.map(|session| session.info().id),
                    result: Err(why),
                }
            };

            let starting = tokio::select! {
                started = self.extensions.start(programs, self.own()) => started,
                _ = run.cancel().cancelled() => return failed("cancelled".to_string()),
            };

            let offers: Offers = match starting {
                Ok(offers) => offers,
                Err(error) => {
                    return failed(format!(
                        "{error}; take it out with {EXTENSION_RM}, or from {CONFIG_FILE}"
                    ));
                }
            };

            let session = match self.session_for(&params) {
                Ok(session) => session,
                Err(error) => return failed(error.to_string()),
            };

            let id = session.info().id;
            let tools = offers.tools(&id);

            let system = System {
                text: SYSTEM_PROMPT.to_string(),
                tools: tools.iter().map(|tool| tool.def()).collect(),
            };

            // From here on what the run tells names its session, which is
            // how a front end learns the id of a new one.
            run.attach(&id);

            let teller = run.teller(&id);

            let theirs = offers.sections(&self.dir, &id, run.cancel()).await;

            let begun = session.state().and_then(|state| {
                let mut now = ambient::sections(&places);

                now.extend(ambient::brought(theirs, &state.sections));

                let changed = ambient::changes(now, &state.sections);

                if !changed.is_empty() {
                    let names = changed.iter().map(|section| section.name.clone()).collect();

                    teller.context(names);
                }

                if params.resume {
                    session.resume(&system, changed)
                } else {
                    session.begin(&system, changed, &params.objective, &params.files)
                }
            });

            let mut conversation = match begun {
                Ok(conversation) => conversation,
                Err(error) => {
                    return Finished {
                        session: Some(id),
                        result: Err(error.to_string()),
                    };
                }
            };

            // The options the provider's configuration sets are under
            // those chosen, and only the provider says which they are. A
            // provider that does not start is told as the run's failure.
            match in_force(&*provider, config.as_ref(), stamp.options.take()).await {
                Ok(options) => stamp.options = options,

                Err(error) => {
                    let ending = Ending::Failed(error.to_string());

                    return Finished {
                        session: Some(id),
                        result: ended(&session, ending),
                    };
                }
            }

            // The run stops when the front end cancels it, and also when
            // it cannot be recorded, which is no cancel of the person's.
            let stop = run.cancel().child_token();

            let followers = Arc::new(Followers {
                recorder: Recorder::new(session.clone(), stamp.clone(), stop.clone()),
                run: run.clone(),
            });

            let summarizer = Summarizer {
                session: session.clone(),
                provider: provider.clone(),
                stamp: stamp.clone(),
                compact_at: limits.compact_at,
                teller,
            };

            let agent_loop = Loop {
                model: Arc::new(ProviderModel {
                    provider,
                    model: stamp.model,
                    options: stamp.options,
                    max_tokens: stamp.max_tokens,
                    retry_waits: RETRY_WAITS.to_vec(),
                    listener: followers.clone(),
                }),
                tools,
                system: system.text,
                dir: self.dir.clone(),
                observer: followers.clone(),
                inbox: Some(run.clone()),
                asker: Some(run.clone()),
                compactor: Some(Arc::new(summarizer)),
                max_turns: limits.max_turns,
            };

            let ran = agent_loop.run(&mut conversation, &stop).await;

            let ending = match (ran, followers.recorder.failed()) {
                (_, Some(unrecorded)) => {
                    Ending::Failed(format!("the run could not be recorded: {unrecorded}"))
                }
                (Ok(()), None) => Ending::Done,
                (Err(_), None) if run.cancel().is_cancelled() => Ending::Cancelled,
                (Err(error), None) => Ending::Failed(error.to_string()),
            };

            Finished {
                session: Some(id),
                result: ended(&session, ending),
            }
        }))
    }

    async fn describe(&self) -> Result<Described, String> {
        let chosen = self.now().chosen.clone();
        let config = self.configuration.provider(&chosen.provider)?.config;
        let (_, source) = self.source(Some(&chosen.provider))?;
        let offers = source.describe().await.map_err(words)?;
        let set = configured(config.as_ref(), &offers);

        Ok(Described {
            provider: chosen.provider,
            model: chosen.model,
            options: over(set.as_ref(), chosen.options.as_ref()),
            offers,
            extensions: self.extension_functions().await,
        })
    }

    async fn function(&self, name: &str, params: Option<Value>) -> Result<HostResult, String> {
        self.call(name, params).await
    }

    async fn invoke(
        &self,
        call: Invocation,
        dialog: Arc<dyn Dialog>,
    ) -> Result<Box<RawValue>, String> {
        if let Owner::Extension(name) = call.owner {
            return self
                .extensions
                .invoke(&name, &call.name, call.params.as_deref(), dialog)
                .await
                .map_err(words);
        }

        let (_, source) = self.source(None)?;

        source
            .invoke(&call.name, call.params.as_deref(), dialog)
            .await
            .map_err(words)
    }

    async fn processes(&self) -> Result<Vec<ProcessUse>, String> {
        let mut started = HashMap::new();

        for group in self.tools.background() {
            started.insert(group, Started::of(ProcessRole::Background));
        }

        for (name, source) in &self.now().sources {
            for pid in source.pids() {
                let provider = Started {
                    role: ProcessRole::Provider,
                    name: Some(name.clone()),
                };

                started.insert(pid, provider);
            }
        }

        for (name, pid) in self.extensions.pids() {
            let extension = Started {
                role: ProcessRole::Extension,
                name: Some(name),
            };

            started.insert(pid, extension);
        }

        if let Some(pid) = self.frontend_pid {
            started.insert(pid, Started::of(ProcessRole::Frontend));
        }

        processes::now(&started).await
    }

    fn slow(&self, name: &str) -> bool {
        functions::slow(name)
    }

    fn history(&self) -> Option<Result<History, String>> {
        // A new session holds nothing yet.
        let Some(session) = self.now().session.clone() else {
            return Some(Ok(History::default()));
        };

        let told = session.entries().map(|entries| History {
            session: Some(session.info().id),
            events: history(&entries).into_iter().map(told::past).collect(),
        });

        Some(told.map_err(|error| error.to_string()))
    }

    fn recall(&self) -> Option<Result<Vec<String>, String>> {
        let asked = self.store.recall(&self.dir.display().to_string(), RECALLED);

        Some(asked.map_err(|error| error.to_string()))
    }
}

/// The options of a request: those the provider's configuration sets, which
/// only the provider says which they are, under those chosen.
pub(crate) async fn in_force(
    provider: &dyn Source,
    config: Option<&Value>,
    chosen: Option<Value>,
) -> Result<Option<Value>, ProviderError> {
    if config.is_none() {
        return Ok(chosen);
    }

    let offers = provider.describe().await?;

    Ok(over(configured(config, &offers).as_ref(), chosen.as_ref()))
}

/// Leaves the ending of a run in its session, and says how the run ended.
/// Every run leaves one; a run that cannot did not end well, whatever the
/// model did.
fn ended(session: &Session, ending: Ending) -> Result<(), String> {
    match (session.finish(&ending), ending) {
        (Err(error), _) => Err(format!("the end of the run could not be recorded: {error}")),
        (Ok(()), Ending::Failed(why)) => Err(why),
        (Ok(()), Ending::Done | Ending::Cancelled) => Ok(()),
    }
}

/// What a session is called when nobody named it: the first line of what
/// its first run was asked, cut where it gets long, or the name of the
/// first file it was given when nothing else was said.
fn title(params: &RunParams) -> String {
    let said = params.objective.trim().lines().next();

    let line = said.unwrap_or_else(|| {
        let file = params.files.first().map(Path::new);

        file.and_then(Path::file_name)
            .and_then(OsStr::to_str)
            .unwrap_or_default()
    });

    line.chars().take(TITLE_CHARS).collect()
}
