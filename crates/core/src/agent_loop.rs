use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::de::IgnoredAny;
use tokio_util::sync::CancellationToken;

use crate::conversation::{Conversation, Said};
use crate::message::{Block, Message, ToolCall, ToolResult};
use crate::model::{Model, ModelError, Request, Response, Stop};
use crate::tool::{Person, Tool, ToolDef, Work};

/// How many answers in a row may be cut by the limit on their length before
/// the run gives up instead of looping.
const MAX_CONTINUATIONS: usize = 3;

/// What the harness tells the model about an answer that was cut. Both are
/// part of the conversation, so the model's history shows exactly what it
/// was told.
const CUT_TEXT: &str =
    "[harness] Your response was cut off by the output limit. Continue exactly where it stopped.";

const CUT_CALL: &str = "not executed: the response was cut off by the output limit before this call was complete. Send it again; if it is large, split the work into smaller calls.";

/// What happens during a run. Besides `Text`, `ToolProgress`, and `Notice`,
/// each event is something added to the conversation, so whoever listens can
/// keep all of it as it happens.
#[derive(Debug, Clone, Copy)]
pub enum Event<'a> {
    /// A piece of the model's answer, as it is written.
    Text(&'a str),
    /// The model's whole message.
    Answered { message: &'a Message, stop: Stop },
    /// A call is about to run.
    ToolStarted(&'a ToolCall),
    /// A call in progress says what it is doing.
    ToolProgress { call: &'a ToolCall, text: &'a str },
    /// A call got its result. One that was not run, because the answer that
    /// made it was cut, finishes without having started.
    ToolFinished {
        call: &'a ToolCall,
        result: &'a ToolResult,
        took: Duration,
    },
    /// The model was told what the user said to the run.
    Steered(&'a Said),
    /// The model was told something by the harness.
    Told(&'a str),
    /// What the user should know that the model did not say: something the
    /// loop did on its own.
    Notice(&'a str),
}

/// Is told what happens during a run. It is how whoever follows the work
/// sees it; the loop works the same whoever listens.
pub trait Observer: Send + Sync {
    fn event(&self, event: Event<'_>);
}

/// Holds what the user says to a run while it works. The loop looks before
/// every request, so what was said reaches the model at its next turn.
pub trait Inbox: Send + Sync {
    /// Returns what was said since the last call, in order.
    fn take(&self) -> Vec<Said>;
}

/// Asks the person who follows a run what a call in progress needs to know.
#[async_trait]
pub trait Asker: Send + Sync {
    /// Waits for what they type, or for why there is no answer. With
    /// `secret` the answer is not shown while it is typed. Dropping the
    /// future takes the question back.
    async fn ask(&self, call: &ToolCall, question: &str, secret: bool) -> Result<String, String>;
}

/// Replaces a conversation the model has no room for with a shorter one that
/// says the same. The loop knows when to look, and not how it is done.
#[async_trait]
pub trait Compactor: Send + Sync {
    /// Replaces the conversation when it is about to fill what the model
    /// holds. It is called before every request.
    async fn compact(&self, conversation: &mut Conversation) -> Result<(), ModelError>;

    /// Replaces the conversation when `error` says that the request with it
    /// did not fit, and says whether it did. `said` is what the user said
    /// since the model last answered, which the new one has to hold whole.
    async fn recover(
        &self,
        conversation: &mut Conversation,
        error: &ModelError,
        said: &[Said],
    ) -> Result<bool, ModelError>;
}

/// Why a run ended without the model finishing.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("the run was cancelled")]
    Cancelled,
    #[error("the model refused the request")]
    Refused,
    #[error("the response hit the output limit {0} times in a row")]
    CutShort(usize),
    #[error("the run was stopped after {0} turns")]
    TurnLimit(usize),
    #[error("there is nothing to answer: the conversation does not end in the user's turn")]
    NothingToAnswer,
    #[error(transparent)]
    Model(ModelError),
    /// The conversation had to be replaced by a shorter one, and was not.
    #[error(transparent)]
    Compaction(ModelError),
}

/// The loop of the harness, with everything a run needs. Each dependency is
/// a trait or plain data, so any of them can be replaced without touching
/// the others.
pub struct Loop {
    pub model: Arc<dyn Model>,
    /// The tools the model may call, in the order they are declared to it.
    pub tools: Vec<Arc<dyn Tool>>,
    pub system: String,
    /// The directory the tools work in.
    pub dir: PathBuf,
    pub observer: Arc<dyn Observer>,
    /// How the user speaks to a run in progress, when they can.
    pub inbox: Option<Arc<dyn Inbox>>,
    /// How a call asks the person something, when there is one to ask.
    pub asker: Option<Arc<dyn Asker>>,
    /// What keeps the conversation within what the model holds. Without it
    /// a request that does not fit ends the run.
    pub compactor: Option<Arc<dyn Compactor>>,
    /// Ends a run that keeps going. `None` means no limit.
    pub max_turns: Option<usize>,
}

impl Loop {
    /// Asks the model to answer the conversation and runs the tool calls it
    /// makes, until it stops calling them, which is how the model says the
    /// work is done. Whatever way the run ends, the conversation holds all
    /// that was said in it.
    pub async fn run(
        &self,
        conversation: &mut Conversation,
        cancel: &CancellationToken,
    ) -> Result<(), RunError> {
        let tools: Vec<ToolDef> = self.tools.iter().map(|tool| tool.def()).collect();
        let mut cuts = 0;
        let mut turns = 0;

        // What the user said since the model last answered, and whether the
        // last request did not fit.
        let mut said = Vec::new();
        let mut overflowed = false;

        // A run that was stopped in the middle of its calls left them open.
        conversation.interrupt();

        loop {
            turns += 1;

            if let Some(limit) = self.max_turns
                && turns > limit
            {
                return Err(RunError::TurnLimit(limit));
            }

            said.extend(self.listen(conversation));

            if !conversation.awaits_answer() {
                return Err(RunError::NothingToAnswer);
            }

            self.compact(conversation, cancel).await?;

            let response = match self.turn(conversation, &tools, cancel).await {
                // One that did not fit is sent again once, shorter. A second
                // in a row means that even the shorter one is too much.
                Err(RunError::Model(error)) if !overflowed => {
                    self.recover(conversation, error, &said, cancel).await?;
                    overflowed = true;

                    continue;
                }

                answer => answer?,
            };

            overflowed = false;
            said.clear();

            let calls: Vec<ToolCall> = response
                .content
                .into_iter()
                .filter_map(|block| match block {
                    Block::ToolCall(call) => Some(call),
                    _ => None,
                })
                .collect();

            match response.stop {
                Stop::Refusal => return Err(RunError::Refused),

                Stop::Cut => {
                    cuts += 1;

                    if cuts > MAX_CONTINUATIONS {
                        return Err(RunError::CutShort(cuts));
                    }

                    self.continue_cut(conversation, &calls);

                    continue;
                }

                Stop::End => cuts = 0,
            }

            if !calls.is_empty() {
                self.execute(conversation, &calls, cancel).await?;

                continue;
            }

            // The model is done, unless the user said something it has not
            // read.
            said = self.listen(conversation);

            if said.is_empty() {
                return Ok(());
            }
        }
    }

    /// Makes room for the next request when the conversation is about to
    /// fill what the model holds.
    async fn compact(
        &self,
        conversation: &mut Conversation,
        cancel: &CancellationToken,
    ) -> Result<(), RunError> {
        let Some(compactor) = &self.compactor else {
            return Ok(());
        };

        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(RunError::Cancelled),
            done = compactor.compact(conversation) => done.map_err(RunError::Compaction),
        }
    }

    /// Makes room after a request that failed because it did not fit. Any
    /// other failure is the run's.
    async fn recover(
        &self,
        conversation: &mut Conversation,
        error: ModelError,
        said: &[Said],
        cancel: &CancellationToken,
    ) -> Result<(), RunError> {
        let Some(compactor) = &self.compactor else {
            return Err(RunError::Model(error));
        };

        let recovered = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(RunError::Cancelled),
            recovered = compactor.recover(conversation, &error, said) => recovered,
        };

        match recovered {
            Ok(true) => Ok(()),
            Ok(false) => Err(RunError::Model(error)),
            Err(error) => Err(RunError::Compaction(error)),
        }
    }

    /// Adds what the user told the run since the loop last looked, so the
    /// model reads it in its next request, and returns it.
    fn listen(&self, conversation: &mut Conversation) -> Vec<Said> {
        let Some(inbox) = &self.inbox else {
            return Vec::new();
        };

        let said = inbox.take();

        for said in &said {
            conversation.say(said.clone());
            self.observer.event(Event::Steered(said));
        }

        said
    }

    /// Sends the conversation to the model and adds its answer.
    async fn turn(
        &self,
        conversation: &mut Conversation,
        tools: &[ToolDef],
        cancel: &CancellationToken,
    ) -> Result<Response, RunError> {
        let request = Request {
            system: &self.system,
            messages: conversation.messages(),
            tools,
        };

        let mut streamed = false;

        let mut on_text = |text: &str| {
            streamed = true;
            self.observer.event(Event::Text(text));
        };

        let response = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(RunError::Cancelled),
            answer = self.model.respond(request, &mut on_text) => answer.map_err(RunError::Model)?,
        };

        // Telling the text as it is written is optional. Without it the text
        // is told when the message arrives, so it is seen either way.
        if !streamed {
            for block in &response.content {
                if let Block::Text { text, .. } = block {
                    self.observer.event(Event::Text(text));
                }
            }
        }

        conversation.answer(response.content.clone());

        if let Some(message) = conversation.messages().last() {
            self.observer.event(Event::Answered {
                message,
                stop: response.stop,
            });
        }

        Ok(response)
    }

    /// Answers a response that was cut short, so the model goes on instead
    /// of the run ending. Its tool calls are not run: any of them may be
    /// incomplete.
    fn continue_cut(&self, conversation: &mut Conversation, calls: &[ToolCall]) {
        self.observer.event(Event::Notice(
            "the response was cut off by the output limit; asking the model to continue",
        ));

        if calls.is_empty() {
            conversation.say(CUT_TEXT);
            self.observer.event(Event::Told(CUT_TEXT));

            return;
        }

        for call in calls {
            let result = ToolResult {
                id: call.id.clone(),
                text: CUT_CALL.to_string(),
                is_error: true,
                images: Vec::new(),
            };

            conversation.result(result.clone());

            self.observer.event(Event::ToolFinished {
                call,
                result: &result,
                took: Duration::ZERO,
            });
        }
    }

    /// Runs the calls in order and adds each result. The calls a cancel
    /// leaves without a result are closed when the conversation goes on.
    async fn execute(
        &self,
        conversation: &mut Conversation,
        calls: &[ToolCall],
        cancel: &CancellationToken,
    ) -> Result<(), RunError> {
        for call in calls {
            if cancel.is_cancelled() {
                return Err(RunError::Cancelled);
            }

            self.observer.event(Event::ToolStarted(call));

            let started = Instant::now();
            let result = self.call(call, cancel).await;
            let took = started.elapsed();

            conversation.result(result.clone());

            self.observer.event(Event::ToolFinished {
                call,
                result: &result,
                took,
            });
        }

        if cancel.is_cancelled() {
            return Err(RunError::Cancelled);
        }

        Ok(())
    }

    async fn call(&self, call: &ToolCall, cancel: &CancellationToken) -> ToolResult {
        let failed = |text: String| ToolResult {
            id: call.id.clone(),
            text,
            is_error: true,
            images: Vec::new(),
        };

        let Some(tool) = self.tools.iter().find(|tool| tool.def().name == call.name) else {
            return failed(format!("unknown tool {:?}", call.name));
        };

        // Arguments arrive as the model wrote them, so they are checked here,
        // at the boundary, before a tool sees them.
        if serde_json::from_str::<IgnoredAny>(&call.args).is_err() {
            return failed("invalid arguments: not valid JSON".to_string());
        }

        let work = Work {
            dir: &self.dir,
            cancel,
            person: &Follower {
                observer: &*self.observer,
                asker: self.asker.as_deref(),
                call,
            },
        };

        match tool.run(&work, &call.args).await {
            Ok(output) => ToolResult {
                id: call.id.clone(),
                text: output.text,
                is_error: false,
                images: output.images,
            },
            Err(error) => failed(error.to_string()),
        }
    }
}

/// Who follows the run, as one of its calls reaches them.
struct Follower<'a> {
    observer: &'a dyn Observer,
    asker: Option<&'a dyn Asker>,
    call: &'a ToolCall,
}

#[async_trait]
impl Person for Follower<'_> {
    fn tell(&self, text: &str) {
        self.observer.event(Event::ToolProgress {
            call: self.call,
            text,
        });
    }

    async fn ask(&self, question: &str, secret: bool) -> Result<String, String> {
        match self.asker {
            Some(asker) => asker.ask(self.call, question, secret).await,
            None => Err("there is nobody to ask".to_string()),
        }
    }
}
