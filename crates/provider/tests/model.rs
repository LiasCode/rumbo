use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rumbo_core::{Block, Message, Model, Request, Role, Stop, ToolDef};
use rumbo_provider::{
    CompleteParams, Completion, Listener, OnPiece, Piece, Provider, ProviderError, ProviderModel,
    RETRY_WAITS, Report, Usage,
};
use serde_json::{Value, json};

/// A provider that answers with what it was given, in order, and keeps what
/// it was asked.
struct Script {
    answers: Mutex<VecDeque<Result<Completion, ProviderError>>>,
    asked: Mutex<Vec<String>>,
    /// Whether it tells the text of an answer as it is written. One that
    /// does not still says what the model thinks.
    streams: bool,
}

impl Script {
    fn new(answers: Vec<Result<Completion, ProviderError>>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.into()),
            asked: Mutex::default(),
            streams: true,
        })
    }

    /// A provider that says its answers only when they are whole.
    fn silent(answers: Vec<Result<Completion, ProviderError>>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.into()),
            asked: Mutex::default(),
            streams: false,
        })
    }
}

#[async_trait]
impl Provider for Script {
    async fn complete(
        &self,
        params: CompleteParams<'_>,
        on_piece: &mut OnPiece<'_>,
    ) -> Result<Completion, ProviderError> {
        self.asked.lock().unwrap().push(format!(
            "{} {} {} {:?} {:?} {}",
            params.model,
            params.system,
            params.messages.len(),
            params.max_tokens,
            params.options.map(Value::to_string),
            params.tools.len(),
        ));

        let answer = self.answers.lock().unwrap().pop_front().unwrap();

        if !self.streams {
            on_piece(Piece::Thought("hm"));
        }

        if let Ok(completion) = &answer
            && self.streams
        {
            for block in &completion.content {
                if let Block::Text { text, .. } = block {
                    on_piece(Piece::Text(text));
                }
            }
        }

        answer
    }
}

/// Keeps what was reported, one line a report.
#[derive(Default)]
struct Reports(Mutex<Vec<String>>);

impl Listener for Reports {
    fn report(&self, report: Report<'_>) {
        let line = match report {
            Report::Thought(text) => format!("thought: {text}"),
            Report::Answered {
                usage,
                context_window,
                ..
            } => format!(
                "answered: {} in, {} out, window {context_window:?}",
                usage.input, usage.output
            ),
            Report::Retrying { error, wait } => format!("retrying in {}s: {error}", wait.as_secs()),
        };

        self.0.lock().unwrap().push(line);
    }
}

fn said(text: &str) -> Result<Completion, ProviderError> {
    Ok(Completion {
        content: vec![Block::text(text)],
        stop: Stop::End,
        usage: Usage {
            input: 10,
            output: 2,
            ..Usage::default()
        },
        context_window: Some(200_000),
    })
}

fn busy() -> Result<Completion, ProviderError> {
    Err(ProviderError::Transient("429 rate limited".to_string()))
}

fn model_of(provider: Arc<Script>, reports: Arc<Reports>) -> ProviderModel {
    ProviderModel {
        provider,
        model: "big-1".to_string(),
        options: Some(json!({"effort": "high"})),
        max_tokens: Some(4096),
        retry_waits: RETRY_WAITS.to_vec(),
        listener: reports,
    }
}

/// What the loop asks: a conversation of one message, and no tools.
async fn respond(model: &ProviderModel) -> (Result<Stop, String>, Vec<String>) {
    let messages = [Message {
        role: Role::User,
        content: vec![Block::text("hello")],
    }];

    let tools: [ToolDef; 0] = [];
    let mut told = Vec::new();

    let request = Request {
        system: "Be brief.",
        messages: &messages,
        tools: &tools,
    };

    let response = model
        .respond(request, &mut |text: &str| told.push(text.to_string()))
        .await;

    (
        response
            .map(|response| response.stop)
            .map_err(|error| error.to_string()),
        told,
    )
}

#[tokio::test]
async fn a_request_carries_what_was_chosen_for_the_provider() {
    let provider = Script::new(vec![said("Hello.")]);
    let reports = Arc::new(Reports::default());
    let model = model_of(provider.clone(), reports.clone());

    let (stop, told) = respond(&model).await;

    assert_eq!(stop, Ok(Stop::End));
    assert_eq!(told, ["Hello."]);

    assert_eq!(
        *provider.asked.lock().unwrap(),
        ["big-1 Be brief. 1 Some(4096) Some(\"{\\\"effort\\\":\\\"high\\\"}\") 0"]
    );

    assert_eq!(
        *reports.0.lock().unwrap(),
        ["answered: 10 in, 2 out, window Some(200000)"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_request_that_failed_for_a_passing_reason_is_sent_again() {
    let provider = Script::new(vec![busy(), busy(), said("Hello.")]);
    let reports = Arc::new(Reports::default());
    let model = model_of(provider.clone(), reports.clone());
    let started = tokio::time::Instant::now();

    let (stop, _) = respond(&model).await;

    assert_eq!(stop, Ok(Stop::End));
    assert_eq!(started.elapsed(), Duration::from_secs(12));
    assert_eq!(provider.asked.lock().unwrap().len(), 3);

    assert_eq!(
        *reports.0.lock().unwrap(),
        [
            "retrying in 2s: 429 rate limited",
            "retrying in 10s: 429 rate limited",
            "answered: 10 in, 2 out, window Some(200000)",
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_request_that_keeps_failing_fails_after_the_last_pause() {
    let provider = Script::new((0..5).map(|_| busy()).collect());
    let reports = Arc::new(Reports::default());
    let model = model_of(provider.clone(), reports.clone());

    let (stop, _) = respond(&model).await;

    assert_eq!(stop, Err("429 rate limited".to_string()));
    assert_eq!(provider.asked.lock().unwrap().len(), 5);
    assert_eq!(reports.0.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn a_request_that_cannot_succeed_later_is_not_sent_again() {
    for failure in [
        ProviderError::Failed("no such model".to_string()),
        ProviderError::Overflow("the request does not fit".to_string()),
    ] {
        let provider = Script::new(vec![Err(failure.clone())]);
        let reports = Arc::new(Reports::default());
        let model = model_of(provider.clone(), reports.clone());

        let (stop, _) = respond(&model).await;

        assert_eq!(stop, Err(failure.to_string()));
        assert_eq!(provider.asked.lock().unwrap().len(), 1);
        assert!(reports.0.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn an_answer_is_told_before_it_is_reported_however_the_provider_tells_it() {
    let told = [
        "text: Hello.",
        "answered: 10 in, 2 out, window Some(200000)",
    ];

    // What is thought is no text of the answer, which is still to be told.
    for (provider, expected) in [
        (Script::new(vec![said("Hello.")]), told.to_vec()),
        (
            Script::silent(vec![said("Hello.")]),
            [&["thought: hm"], &told[..]].concat(),
        ),
    ] {
        let reports = Arc::new(Reports::default());
        let model = model_of(provider, reports.clone());

        let messages = [Message {
            role: Role::User,
            content: vec![Block::text("hello")],
        }];

        let request = Request {
            system: "Be brief.",
            messages: &messages,
            tools: &[],
        };

        // What is told goes where the reports go, to see their order.
        let heard = reports.clone();

        model
            .respond(request, &mut |text: &str| {
                heard.0.lock().unwrap().push(format!("text: {text}"));
            })
            .await
            .unwrap();

        assert_eq!(*reports.0.lock().unwrap(), expected);
    }
}
