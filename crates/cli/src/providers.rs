use std::sync::Arc;

use rumbo_agent::{Providers, Set, Source};
use rumbo_provider::{Diagnostics, Pool};

use crate::config::Config;
use crate::home::Home;
use crate::plugins::{self, Kind};
use crate::programs;

/// The providers there are: those the user registered, and those the
/// plugins bring, as the configuration was when rumbo started.
pub struct Registered {
    pub config: Config,
    pub home: Home,
}

impl Providers for Registered {
    /// Each is told by the command that starts it. One that cannot be
    /// started is listed, too, with why.
    fn all(&self) -> Result<Vec<(String, String)>, String> {
        let mut names = plugins::names(&self.config, &self.home, Kind::Provider)
            .map_err(|error| error.to_string())?;

        names.extend(self.config.providers.keys().cloned());

        let told = names.into_iter().map(|name| {
            let about = match programs::provider(&self.config, &self.home, &name) {
                Ok(program) => program.command.join(" "),
                Err(error) => error.to_string(),
            };

            (name, about)
        });

        Ok(told.collect())
    }

    fn set(&self, name: &str) -> Result<Set, String> {
        let program = programs::provider(&self.config, &self.home, name)
            .map_err(|error| error.to_string())?;

        Ok(Set {
            model: program.model,
            config: program.config,
        })
    }

    /// A provider is a process of its own, started when it is first needed.
    fn connect(&self, name: &str, diagnostics: Diagnostics) -> Result<Arc<dyn Source>, String> {
        let program = programs::provider(&self.config, &self.home, name)
            .map_err(|error| error.to_string())?;

        Ok(Arc::new(Pool::new(
            program.command,
            program.config,
            diagnostics,
        )))
    }
}
