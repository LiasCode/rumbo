//! What the tests have instead of a model's server and of the host.

// Each file of tests uses some of it.
#![allow(dead_code)]

pub mod host;
pub mod openai;
pub mod server;

use std::time::Duration;

/// Waits for what the test expects to happen, and fails when it does not.
pub async fn soon<T>(expected: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), expected)
        .await
        .expect("it did not happen")
}
