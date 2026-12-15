use async_trait::async_trait;
use rumbo_provider::{Description, Pool, Provider, ProviderError};

/// The provider of a harness: what answers its requests, and says what can
/// be chosen and asked of it.
#[async_trait]
pub trait Source: Provider {
    /// Says what the provider offers, which may take starting it.
    async fn describe(&self) -> Result<Description, ProviderError>;

    /// Stops the provider, when the harness is done with it.
    async fn close(&self);
}

#[async_trait]
impl Source for Pool {
    async fn describe(&self) -> Result<Description, ProviderError> {
        self.ready().await?;

        Ok(self.description().unwrap_or_default())
    }

    async fn close(&self) {
        Pool::close(self).await;
    }
}
