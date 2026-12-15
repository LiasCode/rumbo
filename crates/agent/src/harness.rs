use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use rumbo_core::tools::Tools;
use rumbo_core::{Loop, SYSTEM_PROMPT, Tool};
use rumbo_frontend::{
    Attached, Connection, Described, Finished, FrontendError, Handle, History, Host, HostResult,
    Run, RunParams, SOURCE_PROVIDER, State, Work,
};
use rumbo_provider::{Diagnostics, Function, ProviderModel, RETRY_WAITS};
use rumbo_session::{Ending, New, Recorder, Session, SessionError, Stamp, Store, System, history};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::followers::Followers;
use crate::source::Source;
use crate::told;

/// How many of the things a person asked a front end is told, at most.
const RECALLED: usize = 1000;

/// The function of the host that ends it.
const QUIT: &str = "quit";

/// The longest title a session is given from what its first run was asked.
const TITLE_CHARS: usize = 60;

/// What a harness is started with.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    /// The directory the sessions are kept under.
    pub data: PathBuf,
    /// The directory a new session works in, which is its root.
    pub dir: PathBuf,
    /// The session to continue. Without one, the first run makes one.
    pub session: Option<String>,
    /// What the provider is called.
    pub provider: String,
    /// The model the runs use unless they say otherwise. Empty when
    /// nothing chose one, which leaves it to the session that is
    /// continued, or to each run.
    pub model: String,
    /// The values chosen for the provider's options, as an object.
    pub options: Option<Value>,
    /// The limit on the length of an answer. `None` is the provider's own.
    pub max_tokens: Option<u32>,
    /// What the user already asked for, which the front end is to run.
    pub objective: Option<String>,
    /// Whether the user asked to continue the session's unfinished run.
    pub resume: bool,
    /// What the user chose for the front end, whose meaning is its own.
    pub frontend: Option<Value>,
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
/// until the front end closes the connection or asks the host to quit.
/// `connect` makes the provider, given where its diagnostics go, which is
/// to the front end.
pub async fn serve<R, W>(
    reader: R,
    writer: W,
    settings: Settings,
    connect: impl FnOnce(Diagnostics) -> Arc<dyn Source>,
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
    // unless this start chose otherwise.
    let info = session.as_ref().map(|session| session.info());

    let dir = info.map_or_else(|| settings.dir.clone(), |info| PathBuf::from(&info.dir));

    let model = match info {
        Some(info) if settings.model.is_empty() => info.model.clone(),
        _ => settings.model.clone(),
    };

    let options = match info {
        Some(info) if settings.options.is_none() => info.options.clone(),
        _ => settings.options.clone(),
    };

    let attached = Attached {
        dir: dir.display().to_string(),
        session: info.map(|info| info.id.clone()),
        title: info.map(|info| info.title.clone()),
        provider: settings.provider.clone(),
        model: model.clone(),
        objective: settings.objective.clone(),
        resume: settings.resume,
        config: settings.frontend.clone(),
        functions: vec![Function {
            name: QUIT.to_string(),
            description: "Stop the provider and end the host".to_string(),
            group: "system".to_string(),
            ..Function::default()
        }],
    };

    let connection = Connection::open(reader, writer, &attached).await?;
    let handle = connection.handle();

    // The provider's diagnostics are for the person, so they are events:
    // the harness never writes to a terminal.
    let diagnostics = handle.clone();
    let provider = connect(Arc::new(move |line: &str| {
        diagnostics.log(SOURCE_PROVIDER, line)
    }));

    let tools = Tools::new();
    let offered = tools.all();

    let harness = Harness {
        handle,
        store,
        session: Mutex::new(session),
        provider: provider.clone(),
        system: System {
            text: SYSTEM_PROMPT.to_string(),
            tools: offered.iter().map(|tool| tool.def()).collect(),
        },
        tools: offered,
        dir,
        name: settings.provider,
        model,
        options,
        max_tokens: settings.max_tokens,
    };

    let served = connection.serve(Arc::new(harness)).await;

    provider.close().await;
    tools.close();

    Ok(served?)
}

/// What the harness does for its front end.
struct Harness {
    handle: Handle,
    store: Store,
    /// The session, once there is one: a new one is made by its first run.
    session: Mutex<Option<Arc<Session>>>,
    provider: Arc<dyn Source>,
    /// What the model is sent besides the conversation.
    system: System,
    tools: Vec<Arc<dyn Tool>>,
    dir: PathBuf,
    /// What the provider is called.
    name: String,
    model: String,
    options: Option<Value>,
    max_tokens: Option<u32>,
}

impl Harness {
    fn session(&self) -> MutexGuard<'_, Option<Arc<Session>>> {
        self.session.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn state(&self) -> State {
        let session = self.session();
        let info = session.as_ref().map(|session| session.info());

        State {
            dir: self.dir.display().to_string(),
            session: info.map(|info| info.id.clone()),
            title: info.map(|info| info.title.clone()),
            provider: self.name.clone(),
            model: self.model.clone(),
        }
    }

    /// The session a run works in: the harness's, or a new one, called by
    /// what its first run is asked.
    fn session_for(&self, params: &RunParams, stamp: &Stamp) -> Result<Arc<Session>, SessionError> {
        let mut session = self.session();

        if let Some(session) = &*session {
            return Ok(session.clone());
        }

        let made = Arc::new(self.store.create(New {
            dir: self.dir.display().to_string(),
            title: title(&params.objective),
            provider: stamp.provider.clone(),
            model: stamp.model.clone(),
            options: stamp.options.clone(),
        })?);

        *session = Some(made.clone());

        Ok(made)
    }
}

#[async_trait]
impl Host for Harness {
    fn start(&self, params: RunParams, run: Arc<Run>) -> Result<Work, String> {
        let model = Some(&params.model)
            .filter(|model| !model.is_empty())
            .unwrap_or(&self.model);

        if model.is_empty() {
            return Err("no model is chosen; give the run one with model".to_string());
        }

        // What a run says of the options goes over what is in force, one
        // option at a time.
        let stamp = Stamp {
            provider: self.name.clone(),
            model: model.clone(),
            options: over(self.options.as_ref(), params.options.as_ref()),
            max_tokens: self.max_tokens,
        };

        // Refused now, not once the run is accepted: there is nothing of
        // such a run to tell.
        if params.resume {
            let unfinished = match &*self.session() {
                Some(session) => {
                    session
                        .state()
                        .map_err(|error| error.to_string())?
                        .unfinished
                }
                None => false,
            };

            if !unfinished {
                return Err(SessionError::NothingToResume.to_string());
            }
        }

        let session = self
            .session_for(&params, &stamp)
            .map_err(|error| error.to_string())?;

        let provider = self.provider.clone();
        let tools = self.tools.clone();
        let system = self.system.clone();
        let dir = self.dir.clone();

        Ok(Box::pin(async move {
            let id = session.info().id.clone();

            // From here on what the run tells names its session, which is
            // how a front end learns the id of a new one.
            run.attach(&id);

            let begun = if params.resume {
                session.resume(&system)
            } else {
                session.begin(&system, &params.objective, &params.files)
            };

            let mut conversation = match begun {
                Ok(conversation) => conversation,
                Err(error) => {
                    return Finished {
                        session: Some(id),
                        result: Err(error.to_string()),
                    };
                }
            };

            // The run stops when the front end cancels it, and also when
            // it cannot be recorded, which is no cancel of the person's.
            let stop = run.cancel().child_token();

            let followers = Arc::new(Followers {
                recorder: Recorder::new(session.clone(), stamp.clone(), stop.clone()),
                run: run.clone(),
            });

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
                dir,
                observer: followers.clone(),
                inbox: Some(run.clone()),
                max_turns: None,
            };

            let ended = agent_loop.run(&mut conversation, &stop).await;

            let ending = match (ended, followers.recorder.failed()) {
                (_, Some(unrecorded)) => {
                    Ending::Failed(format!("the run could not be recorded: {unrecorded}"))
                }
                (Ok(()), None) => Ending::Done,
                (Err(_), None) if run.cancel().is_cancelled() => Ending::Cancelled,
                (Err(error), None) => Ending::Failed(error.to_string()),
            };

            // Every run leaves its ending in the session. One that cannot
            // did not end well, whatever the model did.
            let result = match (session.finish(&ending), ending) {
                (Err(error), _) => {
                    Err(format!("the end of the run could not be recorded: {error}"))
                }
                (Ok(()), Ending::Failed(why)) => Err(why),
                (Ok(()), Ending::Done | Ending::Cancelled) => Ok(()),
            };

            Finished {
                session: Some(id),
                result,
            }
        }))
    }

    async fn describe(&self) -> Result<Described, String> {
        let offers = self
            .provider
            .describe()
            .await
            .map_err(|error| error.to_string())?;

        Ok(Described {
            provider: self.name.clone(),
            model: self.model.clone(),
            options: self.options.clone(),
            offers,
        })
    }

    async fn function(&self, name: &str, _params: Option<Value>) -> Result<HostResult, String> {
        if name != QUIT {
            return Err(format!("the host has no function {name}"));
        }

        self.handle.stop();

        Ok(HostResult {
            text: "bye".to_string(),
            values: Vec::new(),
            state: self.state(),
        })
    }

    fn history(&self) -> Option<Result<History, String>> {
        // A new session holds nothing yet.
        let Some(session) = self.session().clone() else {
            return Some(Ok(History::default()));
        };

        let told = session.entries().map(|entries| History {
            session: Some(session.info().id.clone()),
            events: history(&entries).into_iter().map(told::past).collect(),
        });

        Some(told.map_err(|error| error.to_string()))
    }

    fn recall(&self) -> Option<Result<Vec<String>, String>> {
        let asked = self.store.recall(&self.dir.display().to_string(), RECALLED);

        Some(asked.map_err(|error| error.to_string()))
    }
}

/// What a session is called when nobody named it: the first line of what
/// its first run was asked, cut where it gets long.
fn title(objective: &str) -> String {
    let line = objective.trim().lines().next().unwrap_or_default();

    line.chars().take(TITLE_CHARS).collect()
}

/// The values of `under` with those of `over` in their place, where both
/// are objects; otherwise whichever there is, `over` first.
fn over(under: Option<&Value>, over: Option<&Value>) -> Option<Value> {
    match (under, over) {
        (Some(Value::Object(under)), Some(Value::Object(over))) => {
            let mut values = under.clone();

            values.extend(over.clone());

            Some(Value::Object(values))
        }

        (under, over) => over.or(under).cloned(),
    }
}
