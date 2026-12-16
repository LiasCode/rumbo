use std::env;
use std::sync::Arc;

use rumbo_providers::{Addresses, Place, Which};
use tokio::io;

use crate::browser;
use crate::error::Error;
use crate::home::Home;

/// Is a provider rumbo comes with, for the host on standard input and
/// output, until the host is done with it.
pub async fn run(which: Which) -> Result<i32, Error> {
    let place = Place {
        credentials: Home::find()?.credentials,
        environment: Arc::new(|name| env::var(name).ok()),
        browser: Arc::new(browser::open),
        chatgpt: Addresses::default(),
    };

    rumbo_providers::serve(which, place, io::stdin(), io::stdout()).await?;

    Ok(0)
}
