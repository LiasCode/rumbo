use std::env;
use std::sync::Arc;

use rumbo_agent::{Settings, options};
use rumbo_provider::{Choice, Pool};
use rumbo_session::Store;
use serde_json::Value;

use crate::args::Flags;
use crate::chosen::Chosen;
use crate::config::Config;
use crate::error::Error;
use crate::home::Home;
use crate::programs::{self, BuiltIn, Frontend, Program};
use crate::system;

/// What a start of rumbo uses, worked out from the command line, what the
/// user chose, and the session it continues. What is wrong with any of
/// them is found here, before a front end starts.
pub struct Start {
    pub settings: Settings,
    /// What the user chose, with the providers the session can use.
    pub chosen: Chosen,
    /// The front end rumbo is the host of, when it is not the front end
    /// that started rumbo.
    pub frontend: Option<Frontend>,
}

/// Works out a start. `attached` says a front end started rumbo, so rumbo
/// starts none.
pub async fn resolve(flags: Flags, attached: bool) -> Result<Start, Error> {
    let home = Home::find()?;
    let config = Config::read(&home.config)?;
    let file = home.config.display().to_string();

    if flags.resume && !flags.objective.is_empty() {
        return Err(Error::said(
            "-r continues the unfinished run and takes no objective; use -c to give a new one",
        ));
    }

    // The directory rumbo is started in is the root of a new session, and
    // nothing above it is looked at.
    let dir = env::current_dir()?;
    let store = Store::new(&home.data);

    let session = match &flags.session {
        Some(id) => Some(store.session(id)?),

        None if flags.latest || flags.resume => {
            let latest = store.sessions(Some(&dir.display().to_string()))?;

            Some(latest.into_iter().next().ok_or_else(|| {
                Error::said(format!("no session to continue in {}", dir.display()))
            })?)
        }

        None => None,
    };

    let frontend = match (attached, flags.frontend, &config.system.frontend) {
        (true, _, _) => None,
        (false, Some(name), _) => Some(programs::frontend(&config, &home, &name)?),
        (false, None, Some(name)) => Some(programs::frontend(&config, &home, &name.0)?),
        (false, None, None) => Some(programs::frontend(
            &config,
            &home,
            BuiltIn::fitting().name(),
        )?),
    };

    // A new session starts with the default provider, and one that is
    // continued with its own, which a session of before may not have kept.
    let mut name = match &config.system.default_provider {
        Some(name) => name.0.clone(),
        None => String::new(),
    };

    let mut model = String::new();
    let mut chosen: Option<Value> = None;

    if let Some(session) = session
        .as_ref()
        .filter(|session| !session.provider.is_empty())
    {
        name.clone_from(&session.provider);
        model.clone_from(&session.model);
        chosen.clone_from(&session.options);
    }

    // The model and the options are for the provider they were chosen
    // for, so another one starts without them.
    let own = flags.provider.is_none();

    // What the command line chose is the session's from now on, as what a
    // front end chooses for it is.
    let keep = !own || flags.model.is_some() || !flags.options.is_empty();

    if let Some(other) = flags.provider.filter(|other| other != &name) {
        name = other;
        model.clear();
        chosen = None;
    }

    if name.is_empty() {
        return Err(Error::said(format!(
            "no provider chosen: pass -p, or set system.default_provider in {file}"
        )));
    }

    let provider = programs::provider(&config, &home, &name).map_err(|error| match &session {
        Some(session) if own && session.provider == name => Error::said(format!(
            "session {} uses a provider that cannot be started ({error}); \
             register it again, or choose another with -p",
            session.id
        )),

        _ => error,
    })?;

    if model.is_empty() {
        model.clone_from(&provider.model);
    }

    if let Some(given) = flags.model {
        model = given;
    }

    if !flags.options.is_empty() {
        let offered = offered(&name, &provider).await?;

        chosen = options::choose(&name, &offered, chosen.as_ref(), &flags.options)
            .map_err(Error::Said)?
            .options;
    }

    // Each run reads them when it starts, and one that is wrong is said now.
    system::limits(&config.system)?;

    // A front end can choose a model before its first task; one given a
    // task to start with cannot.
    if model.is_empty() && (!flags.objective.is_empty() || flags.resume) {
        return Err(Error::said(format!(
            "no model chosen for {name}: pass -m, or set providers.{name}.model in {file}"
        )));
    }

    let settings = Settings {
        data: home.data.clone(),
        dir,
        user: Some(home.user.clone()),
        session: session.map(|session| session.id),
        provider: name,
        model,
        // An empty object says none is chosen, also to a session that had
        // some.
        options: Some(chosen.unwrap_or_else(|| Value::Object(serde_json::Map::new()))),
        keep,
        objective: Some(flags.objective).filter(|objective| !objective.is_empty()),
        resume: flags.resume,
        frontend: match &frontend {
            Some(Frontend::BuiltIn { config, .. }) => config.clone(),
            Some(Frontend::Program(program)) => program.config.clone(),
            None => None,
        },
        frontend_pid: None,
    };

    Ok(Start {
        settings,
        chosen: Chosen::new(home),
        frontend,
    })
}

/// The options a provider says it accepts, which takes starting it. No
/// front end is attached yet, so what the provider prints is printed here.
async fn offered(name: &str, program: &Program) -> Result<Vec<Choice>, Error> {
    let pool = Pool::new(
        program.command.clone(),
        program.config.clone(),
        Arc::new(|line: &str| eprintln!("{line}")),
    );

    let started = pool.ready().await;
    let described = pool.description().unwrap_or_default();

    pool.close().await;

    match started {
        Ok(_) => Ok(described.options),

        Err(error) => Err(Error::said(format!(
            "{name} did not start, and -o needs it to check the options: {error}"
        ))),
    }
}
