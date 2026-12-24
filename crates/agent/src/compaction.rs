//! Replaces the conversation of a session with a summary of it, which the
//! model writes: before it fills what the model holds, after a request that
//! did not fit, or when a person asks for it.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use rumbo_core::{
    Block, Compactor, Conversation, Message, Model, ModelError, Request, Response, Role, Said, Stop,
};
use rumbo_frontend::Teller;
use rumbo_provider::{
    Listener, Provider, ProviderError, ProviderModel, RETRY_WAITS, Report, Usage,
};
use rumbo_session::{Compaction, Note, NoteKind, Record, Session, Stamp, State};

use crate::configuration::CompactAt;

/// Asks for the summary that will replace the conversation. The last
/// sentence matters: the request still declares the tools, because leaving
/// them out would change the start the provider has in its cache.
const SUMMARIZE: &str = "[harness] The context is almost full. Summarize this conversation inside <summary></summary> tags, so that the work continues from the summary alone, without redoing anything and without being told again what matters. Preserve: (1) the objective, in the user's own words, and every constraint, preference, or decision the user stated; (2) what has been done so far: which files were created or changed and how, and which commands were run with what result; (3) problems that came up and how they were handled; (4) approaches that were tried or ruled out, and why; (5) exactly where the work stands now and what is left to do, in order; (6) details that are hard to reconstruct: paths, names, numbers, exact error messages. Be complete on these even at the cost of length, and brief on everything else. Do not call any tools while writing this summary; respond with text only.";

/// Follows a summary made because the last step did not fit.
pub(crate) const SHED: &str = "\n\nThe last step is not in the summary: the tool calls you had just made returned more than the context could hold, and they were dropped with their results. Do what you still need from that step again, in smaller pieces: read fewer lines at a time, and limit the output of commands.";

const OPENED: &str = "<summary>";
const CLOSED: &str = "</summary>";

/// Writes the summaries of a session, with the provider and the model it
/// uses, and keeps them in it.
pub(crate) struct Summarizer {
    pub session: Arc<Session>,
    pub provider: Arc<dyn Provider>,
    pub stamp: Stamp,
    pub compact_at: CompactAt,
    pub teller: Teller,
}

impl Summarizer {
    /// Replaces the conversation now, whatever its size, and returns how
    /// many tokens it took.
    pub async fn now(&self) -> Result<u64, ModelError> {
        let state = self.session.state()?;

        if state.conversation.messages().len() < 2 {
            return Err("there is no conversation to compact yet".into());
        }

        self.summarize(&state, state.conversation.messages(), "")
            .await?;

        Ok(state.tokens)
    }

    /// Asks the model for a summary of `messages`, as one more request that
    /// starts as the others do, and records the compaction the next request
    /// starts from. `note` is what the model is told after the summary.
    async fn summarize(
        &self,
        state: &State,
        messages: &[Message],
        note: &str,
    ) -> Result<(), ModelError> {
        let failed = |why: String| format!("could not summarize the conversation: {why}");

        let heard = Arc::new(Heard {
            session: self.session.clone(),
            teller: self.teller.clone(),
            answered: Mutex::default(),
        });

        let model = ProviderModel {
            provider: self.provider.clone(),
            model: self.stamp.model.clone(),
            options: self.stamp.options.clone(),
            max_tokens: self.stamp.max_tokens,
            retry_waits: RETRY_WAITS.to_vec(),
            listener: heard.clone(),
        };

        let mut asked = Conversation::from(messages.to_vec());

        asked.say(SUMMARIZE);

        let request = Request {
            system: &state.system.text,
            messages: asked.messages(),
            tools: &state.system.tools,
        };

        // It is no answer to the person, so it is not shown as it comes.
        let response = model
            .respond(request, &mut |_: &str| {})
            .await
            .map_err(|error| failed(error.to_string()))?;

        let Answered {
            usage,
            window,
            took,
        } = heard.answered();

        self.teller.summarized(usage, window);

        if let Some(miss) = state
            .cache
            .miss(&self.stamp.provider, &self.stamp.model, usage)
        {
            self.teller.notice(&miss);
        }

        let summary = summary_of(&response).ok_or_else(|| {
            failed(
                "the model did not return a summary; raise the compact_at setting or start a new \
                 session"
                    .to_string(),
            )
        })?;

        let objective = state.objective.clone().unwrap_or_default();

        self.session
            .append(Record::Compaction(Box::new(Compaction {
                prompt: SUMMARIZE.to_string(),
                text: format!("{}{note}", compacted(&summary, &objective)),
                images: objective.images,
                usage,
                provider: self.stamp.provider.clone(),
                model: self.stamp.model.clone(),
                options: self.stamp.options.clone(),
                max_tokens: self.stamp.max_tokens,
                duration_ms: took.as_millis() as u64,
                version: env!("CARGO_PKG_VERSION").to_string(),
            })))?;

        Ok(())
    }
}

#[async_trait]
impl Compactor for Summarizer {
    async fn compact(&self, conversation: &mut Conversation) -> Result<(), ModelError> {
        let state = self.session.state()?;

        let Some(limit) = self.compact_at.limit(state.window) else {
            return Ok(());
        };

        if state.tokens < limit {
            return Ok(());
        }

        self.teller.notice(&format!(
            "the context reached {} tokens, over the limit of {limit}; summarizing the \
             conversation to free it",
            state.tokens
        ));

        self.summarize(&state, state.conversation.messages(), "")
            .await?;

        *conversation = self.session.state()?.conversation;

        Ok(())
    }

    /// The last step is what did not fit, so the summary is of what came
    /// before it, and the model is told that the step was lost. What the
    /// person said during it is not: it is told again after the summary.
    async fn recover(
        &self,
        conversation: &mut Conversation,
        error: &ModelError,
        said: &[Said],
    ) -> Result<bool, ModelError> {
        if !matches!(error.downcast_ref(), Some(ProviderError::Overflow(_))) {
            return Ok(false);
        }

        let state = self.session.state()?;

        let Some(before) = without_last_step(state.conversation.messages()) else {
            return Err(
                "the request does not fit in the model's context even at its start; \
                        shorten the instructions or use a model with a larger context"
                    .into(),
            );
        };

        self.teller.notice(
            "the request did not fit in the model's context; summarizing the conversation without \
             its last step and trying again",
        );

        self.summarize(&state, before, SHED).await?;

        for said in said {
            self.session.append(Record::Steer(said.clone()))?;
        }

        *conversation = self.session.state()?.conversation;

        Ok(true)
    }
}

/// What the model reads in place of the conversation.
fn compacted(summary: &str, objective: &Said) -> String {
    format!(
        "[harness] The conversation before this point was replaced by this summary to free \
         context:\n\n{OPENED}\n{summary}\n{CLOSED}\n\nThe objective is still:\n{}\n\nContinue from \
         where the summary ends. The files are as the summary describes; read them again when you \
         need their content.",
        objective.words()
    )
}

/// The conversation before the model's last message and what answered it,
/// or nothing when that leaves none.
pub(crate) fn without_last_step(messages: &[Message]) -> Option<&[Message]> {
    let last = messages
        .iter()
        .rposition(|message| message.role == Role::Assistant)?;

    Some(&messages[..last]).filter(|before| !before.is_empty())
}

/// The summary in an answer, which is what is between its tags, or all of
/// its text without them. An answer that was cut or that calls tools has
/// none.
fn summary_of(response: &Response) -> Option<String> {
    let calls = |block: &Block| matches!(block, Block::ToolCall(_));

    if response.stop != Stop::End || response.content.iter().any(calls) {
        return None;
    }

    let text: String = response
        .content
        .iter()
        .filter_map(|block| match block {
            Block::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();

    let summary = match text.split_once(OPENED) {
        Some((_, after)) => after.split_once(CLOSED).map_or(after, |(inside, _)| inside),
        None => &text,
    };

    Some(summary.trim().to_string()).filter(|summary| !summary.is_empty())
}

/// Hears what the request for a summary cost, and records and tells that it
/// was sent again.
struct Heard {
    session: Arc<Session>,
    teller: Teller,
    answered: Mutex<Answered>,
}

#[derive(Clone, Copy, Default)]
struct Answered {
    usage: Usage,
    window: Option<u64>,
    took: Duration,
}

impl Heard {
    fn answered(&self) -> Answered {
        *self.answered.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Listener for Heard {
    fn report(&self, report: Report<'_>) {
        match report {
            // The summary is no answer to the person, nor is this.
            Report::Thought(_) => {}

            Report::Answered {
                usage,
                context_window: window,
                took,
            } => {
                *self.answered.lock().unwrap_or_else(PoisonError::into_inner) = Answered {
                    usage,
                    window,
                    took,
                };
            }

            Report::Retrying { .. } => {
                let text = report.notice().unwrap_or_default();

                self.teller.notice(&text);

                // The summary that follows is recorded or fails by itself.
                let _ = self.session.append(Record::Note(Note {
                    kind: NoteKind::Retry,
                    text,
                }));
            }
        }
    }
}
