use async_trait::async_trait;
use rumbo_provider::{Description, Listing, Pool, Provider, ProviderError};
use serde_json::Value;

/// The provider of a harness: what answers its requests, and says what can
/// be chosen and asked of it. One nothing holds any more stops by itself.
#[async_trait]
pub trait Source: Provider {
    /// Says what the provider offers, which may take starting it.
    async fn describe(&self) -> Result<Description, ProviderError>;

    /// The configuration the provider said is in force, with its own default
    /// for every field it was not given. There is none until it has been
    /// described, and when it says nothing of it.
    fn in_force(&self) -> Option<Value>;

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

    fn in_force(&self) -> Option<Value> {
        self.config()
    }

    async fn list(&self, name: &str) -> Result<Vec<Listing>, ProviderError> {
        Pool::list(self, name).await
    }

    async fn close(&self) {
        Pool::close(self).await;
    }
}
