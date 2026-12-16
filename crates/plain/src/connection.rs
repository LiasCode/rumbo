use rumbo_client::wire::{self, Attached, Event, RunParams, RunResult};
use rumbo_client::{Error, Listener, Speaker, open};
use rumbo_jsonrpc as jsonrpc;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;

/// What this front end is called.
const NAME: &str = "plain";

/// What a run does next.
pub(crate) enum Step {
    /// Something happened in it.
    Event(Box<Event>),
    /// It is over.
    Ended(RunResult),
    /// The host did not take it, and says why.
    Refused(String),
}

/// The host, as a front end that does one thing at a time sees it.
pub(crate) struct Host<R, W> {
    listener: Listener<R>,
    speaker: Speaker<W>,
}

impl<R, W> Host<R, W>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    pub async fn open(reader: R, writer: W) -> Result<(Self, Attached), Error> {
        let (listener, speaker, attached) = open(reader, writer, NAME).await?;

        Ok((Self { listener, speaker }, attached))
    }

    /// Asks for a run, and returns the id that names it.
    pub async fn start(&mut self, params: &RunParams<'_>) -> Result<i64, Error> {
        self.speaker.request(wire::RUN, params).await
    }

    /// Waits for the next thing the run `id` does: something that happens
    /// in it, or its end. Each of `interrupts` asks the host to stop the
    /// run, which still ends by its answer.
    pub async fn step(
        &mut self,
        id: i64,
        interrupts: &mut mpsc::Receiver<()>,
    ) -> Result<Step, Error> {
        let mut listening = true;

        loop {
            let message = tokio::select! {
                message = self.listener.next() => message?,

                interrupt = interrupts.recv(), if listening => {
                    match interrupt {
                        Some(()) => {
                            let cancel = wire::Cancel {
                                run: Some(id),
                                ..wire::Cancel::default()
                            };

                            self.speaker.notify(wire::CANCEL, &cancel).await?;
                        }

                        None => listening = false,
                    }

                    continue;
                }
            };

            match (message.id, message.method.as_deref()) {
                (None, Some(wire::EVENT)) => {
                    if let Some(event) = message.params::<Event>() {
                        return Ok(Step::Event(Box::new(event)));
                    }
                }

                (Some(answered), None) if answered == id => {
                    if let Some(refused) = message.error {
                        return Ok(Step::Refused(refused.message));
                    }

                    let result = message
                        .result
                        .and_then(|result| serde_json::from_str(result.get()).ok());

                    return Ok(Step::Ended(result.unwrap_or_default()));
                }

                // This front end answers nothing the host could ask of it.
                (Some(asked), Some(method)) => {
                    let why = format!("plain does not answer {method}");

                    self.speaker
                        .refuse(asked, jsonrpc::METHOD_NOT_FOUND, &why)
                        .await?;
                }

                _ => {}
            }
        }
    }
}
