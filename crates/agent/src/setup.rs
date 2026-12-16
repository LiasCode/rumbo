use std::sync::Arc;

use rumbo_core::tools::Tools;
use rumbo_extension::{Extensions, Named, Own, Program};
use rumbo_provider::Diagnostics;

use crate::ambient;
use crate::configuration::Configuration;
use crate::functions::words;

/// What is set for the providers and the extensions, whatever session uses
/// them, as a person sees and changes it. Only the program knows what a
/// setting of its own is, so it is started to say it, and a change is tried
/// before it is kept. The functions of the host and the command line both
/// go through it.
///
/// What it does with providers is in `providers.rs`, and with extensions in
/// `extensions.rs`.
pub struct Setup {
    pub(crate) configuration: Arc<dyn Configuration>,
    /// Where what the providers write to their stderr goes, and what the
    /// extensions write to theirs.
    pub(crate) provider_says: Diagnostics,
    pub(crate) extension_says: Named,
    /// Rumbo's own tools, which those of an extension go beside.
    tools: Arc<Tools>,
    /// Held while something changes: it is tried first, which takes a
    /// while, and two changes at once would each be tried without the
    /// other.
    pub(crate) changing: tokio::sync::Mutex<()>,
}

impl Setup {
    /// What is set in `configuration`. What the programs it starts write to
    /// their stderr goes to `provider_says` and `extension_says`.
    pub fn new(
        configuration: Arc<dyn Configuration>,
        provider_says: Diagnostics,
        extension_says: Named,
        tools: Arc<Tools>,
    ) -> Self {
        Self {
            configuration,
            provider_says,
            extension_says,
            tools,
            changing: tokio::sync::Mutex::default(),
        }
    }

    /// Starts the provider `name` and stops it, which is the test that it
    /// works.
    pub async fn provider_starts(&self, name: &str) -> Result<(), String> {
        self.known(name, &[]).await.map(drop)
    }

    /// Starts all the extensions there are and stops them, which is the
    /// test that they work, and that the model can be given what they
    /// declare together.
    pub async fn extensions_start(&self) -> Result<(), String> {
        let trying = Extensions::new(self.extension_says.clone(), str::to_string);
        let started = trying.start(self.extensions()?, self.own()).await;

        trying.close().await;

        started.map(drop).map_err(words)
    }

    /// The extensions there are, as they are started.
    pub(crate) fn extensions(&self) -> Result<Vec<Program>, String> {
        self.configuration
            .extensions()?
            .into_iter()
            .map(|(name, _)| Ok(self.configuration.extension(&name, &[])?.program))
            .collect()
    }

    /// What every run has of rumbo's own, whatever the extensions give it.
    pub(crate) fn own(&self) -> Own {
        Own {
            tools: self.tools.all(),
            sections: ambient::names(),
        }
    }
}
