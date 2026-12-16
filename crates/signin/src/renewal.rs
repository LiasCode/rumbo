use std::time::Duration;

use rumbo_credentials::{Held, Store};
use rumbo_serve::Failure;

/// How often it is looked whether who has the file is done with it.
const LOOK: Duration = Duration::from_millis(50);

/// Waits until the file of `store` is the caller's to change. What has it
/// may be in this process, so the wait lets the rest go on.
pub async fn hold(store: &Store) -> Result<Held<'_>, Failure> {
    loop {
        let held = store
            .try_hold()
            .map_err(|error| Failure::new(error.to_string()))?;

        if let Some(held) = held {
            return Ok(held);
        }

        tokio::time::sleep(LOOK).await;
    }
}

/// Does what renews a sign-in to its end, also when who waits for it goes
/// away. It is renewed with a token that works once, so leaving in the
/// middle would lose it.
pub async fn renewal<T: Send + 'static>(
    renewing: impl Future<Output = Result<T, Failure>> + Send + 'static,
) -> Result<T, Failure> {
    tokio::spawn(renewing)
        .await
        .map_err(|error| Failure::new(format!("the sign-in could not be renewed: {error}")))?
}
