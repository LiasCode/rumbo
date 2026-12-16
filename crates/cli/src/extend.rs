use std::env;
use std::sync::Arc;

use rumbo_extensions::Place;
use tokio::io;

use crate::browser;
use crate::error::Error;
use crate::home::Home;

pub async fn run(command: Vec<String>) -> Result<i32, Error> {
    let place = Place {
        credentials: Home::find()?.credentials,
        environment: Arc::new(|name| env::var(name).ok()),
        browser: Arc::new(browser::open),
        diagnostics: Arc::new(|line| eprintln!("{line}")),
    };

    rumbo_extensions::extend(place, command, io::stdin(), io::stdout())
        .await
        .map_err(|error| Error::said(error.to_string()))?;

    Ok(0)
}
