use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD as BASE64;
use rumbo_serve::{Caller, Failure};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use url::{Url, form_urlencoded};

use crate::Browser;
use crate::listener::Listener;

/// How long the browser has to come back once the person says it did.
const GRACE: Duration = Duration::from_secs(3);

/// A visit of the person's browser to a server to sign in, and the values
/// that tie what it comes back with to it.
pub struct Visit {
    path: &'static str,
    /// Comes back as it went.
    pub state: String,
    /// What only who started the visit knows, to ask for what it gave.
    pub verifier: String,
    listener: Listener,
}

impl Visit {
    /// Starts waiting for the browser on this machine, at `path`, before it
    /// is sent anywhere.
    pub async fn start(path: &'static str) -> Result<Self, Failure> {
        let state = random()?;

        let listener = Listener::start(path, &state).await.map_err(|error| {
            Failure::new(format!(
                "the sign-in could not listen for the browser: {error}"
            ))
        })?;

        Ok(Self {
            path,
            state,
            verifier: random()?,
            listener,
        })
    }

    /// The address the browser comes back to.
    pub fn redirect(&self) -> &str {
        &self.listener.redirect
    }

    /// What says to the server that the verifier is known, without saying
    /// it: its SHA-256, the challenge `S256` of PKCE.
    pub fn challenge(&self) -> String {
        BASE64.encode(Sha256::digest(&self.verifier))
    }

    /// Sends the browser to `address`, and returns what it comes back with.
    /// `invitation` says to the person what for. A browser on another
    /// computer, as over ssh, cannot come back to this one: the person
    /// pastes the address it ended at.
    pub async fn go(
        &mut self,
        address: &str,
        invitation: &str,
        browser: &Browser,
        caller: &Caller,
    ) -> Result<Answer, Failure> {
        caller.say(&format!("{invitation} in your browser, at:\n{address}"));

        if browser(address).is_err() {
            caller.say("rumbo could not open a browser here; open that address in one");
        }

        // The address it ended at carries what signs in, so it is asked for
        // as a secret.
        let written = caller
            .ask(
                "Press Enter once the browser says to go back to rumbo. If it runs on another \
                 computer, paste here the address it ended at.",
                true,
            )
            .await?;

        if let Some(answer) = self.pasted(&written) {
            return if answer.is_of(&self.state) {
                Ok(answer)
            } else {
                Err(Failure::new(
                    "the address pasted is not of this sign-in; try again",
                ))
            };
        }

        match tokio::time::timeout(GRACE, self.listener.came()).await {
            Ok(Some(answer)) => Ok(answer),
            _ => Err(Failure::new(
                "the browser did not come back to rumbo; try again, and over ssh, paste the \
                 address the browser ended at",
            )),
        }
    }

    /// What an address the person pasted says, when it is one the browser
    /// comes back to.
    fn pasted(&self, written: &str) -> Option<Answer> {
        let address = Url::parse(written.trim()).ok()?;

        (address.path() == self.path).then(|| Answer::read(address.query().unwrap_or_default()))
    }
}

/// What the browser comes back with.
pub struct Answer(Vec<(String, String)>);

impl Answer {
    pub(crate) fn read(query: &str) -> Self {
        Self(
            form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect(),
        )
    }

    /// The value called `name`, when there is one and not more.
    pub fn one(&self, name: &str) -> Option<&str> {
        let mut values = self.0.iter().filter(|(called, _)| called == name);

        match (values.next(), values.next()) {
            (Some((_, value)), None) => Some(value),
            _ => None,
        }
    }

    /// Whether there is any value called `name`.
    pub fn has(&self, name: &str) -> bool {
        self.0.iter().any(|(called, _)| called == name)
    }

    /// Whether it is of the visit that has `state`.
    pub(crate) fn is_of(&self, state: &str) -> bool {
        self.one("state")
            .is_some_and(|said| said.as_bytes().ct_eq(state.as_bytes()).into())
    }
}

/// 32 bytes that cannot be guessed, as text an address takes.
pub fn random() -> Result<String, Failure> {
    let mut bytes = [0; 32];

    getrandom::fill(&mut bytes)
        .map_err(|error| Failure::new(format!("the system gives no random bytes: {error}")))?;

    Ok(BASE64.encode(bytes))
}
