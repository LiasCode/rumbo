use std::sync::Arc;

use async_trait::async_trait;
use rumbo_provider::{Description, Diagnostics, Listing, Pool, Provider, ProviderError};
use serde_json::Value;

/// The provider of a harness: what answers its requests, and says what can
/// be chosen and asked of it. One nothing holds any more stops by itself.
#[async_trait]
pub trait Source: Provider {
    /// Says what the provider offers, which may take starting it.
    async fn describe(&self) -> Result<Description, ProviderError>;

    /// Calls the function `name` of the provider, which lists the values of
    /// something that can be chosen.
    async fn list(&self, name: &str) -> Result<Vec<Listing>, ProviderError>;

    /// Stops the provider, when the harness is done with it.
    async fn close(&self);
}

#[async_trait]
impl Source for Pool {
    async fn describe(&self) -> Result<Description, ProviderError> {
        self.ready().await?;

        Ok(self.description().unwrap_or_default())
    }

    async fn list(&self, name: &str) -> Result<Vec<Listing>, ProviderError> {
        Pool::list(self, name).await
    }

    async fn close(&self) {
        Pool::close(self).await;
    }
}

/// The providers there are for a harness to use, by name. Why one cannot be
/// used is said in words for the person.
pub trait Providers: Send + Sync {
    /// The names of the providers, each with what tells a person which one
    /// it is, in the order they are shown.
    fn all(&self) -> Result<Vec<(String, String)>, String>;

    /// What is set for the provider `name`.
    fn set(&self, name: &str) -> Result<Set, String>;

    /// The provider `name`, whose diagnostics go to `diagnostics`. It does
    /// not have to start before something is asked of it.
    fn connect(&self, name: &str, diagnostics: Diagnostics) -> Result<Arc<dyn Source>, String>;
}

/// What is set for a provider, whatever session uses it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Set {
    /// The model a new session starts with. Empty when none is.
    pub model: String,
    /// The provider's configuration, as an object. The provider is started
    /// with it by whoever connects it; the harness reads from it the values
    /// of what the provider describes as options, which go with every
    /// request under those chosen.
    pub config: Option<Value>,
}
