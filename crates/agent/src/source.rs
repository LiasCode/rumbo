use std::sync::Arc;

use async_trait::async_trait;
use rumbo_provider::{Description, Dialog, Listing, Pool, Provider, ProviderError};
use serde_json::Value;
use serde_json::value::RawValue;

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

    /// Calls the function `name` of the provider, whatever it does, and
    /// returns what it answers, unread. It talks with the person through
    /// `dialog` while it works. Dropping the future gives it up.
    async fn invoke(
        &self,
        name: &str,
        params: Option<&RawValue>,
        dialog: Arc<dyn Dialog>,
    ) -> Result<Box<RawValue>, ProviderError>;

    /// The system's ids of the processes the provider is, when it is any.
    fn pids(&self) -> Vec<u32> {
        Vec::new()
    }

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

    async fn invoke(
        &self,
        name: &str,
        params: Option<&RawValue>,
        dialog: Arc<dyn Dialog>,
    ) -> Result<Box<RawValue>, ProviderError> {
        Pool::invoke(self, name, params, dialog).await
    }

    fn pids(&self) -> Vec<u32> {
        Pool::pids(self)
    }

    async fn close(&self) {
        Pool::close(self).await;
    }
}
