use reqwest::Client;
use rumbo_http::{self as http, Refused};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use url::Url;

/// Why a server gave no tokens.
#[derive(Debug)]
pub enum Denied {
    /// It refused to, with the code OAuth has for why, and what it says of
    /// it, which may be nothing.
    Refused { code: String, why: String },
    /// It could not be asked, or what it answers is not OAuth's.
    Failed(String),
}

/// Asks a server for tokens with the fields of a form, and reads them.
pub async fn exchange<T: DeserializeOwned>(
    client: &Client,
    address: Url,
    fields: &[(&str, &str)],
) -> Result<T, Denied> {
    #[derive(Deserialize)]
    struct Said {
        error: String,
        #[serde(default)]
        error_description: String,
    }

    let lost = |failure: rumbo_serve::Failure| Denied::Failed(failure.to_string());

    let response = match http::send(http::form(client, address, fields)).await {
        Ok(response) => response,
        Err(Refused::Lost(failure)) => return Err(lost(failure)),

        Err(Refused::Said(status, said)) => {
            return Err(match serde_json::from_str(&said) {
                Ok(Said {
                    error,
                    error_description,
                }) => Denied::Refused {
                    code: error,
                    why: error_description,
                },

                Err(_) => Denied::Failed(format!("the server answered {status}")),
            });
        }
    };

    let said = response
        .text()
        .await
        .map_err(|error| Denied::Failed(http::words(&error)))?;

    // What is wrong with them is not said, since that could quote them.
    serde_json::from_str(&said)
        .map_err(|_| Denied::Failed("the server answered without the tokens it should".to_string()))
}
