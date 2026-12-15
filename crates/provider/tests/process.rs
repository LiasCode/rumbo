use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rumbo_core::{Block, Message, Role, Stop};
use rumbo_provider::{
    CompleteParams, Diagnostics, Listing, Pool, Process, Provider, ProviderError, Usage,
};
use serde_json::{Value, json};

/// The command of a provider that answers each request it reads with the
/// next of `replies`, whatever the request is, and ends when it has none
/// left. It is the system's shell, so it is there on every system. It first
/// says something on its stderr.
fn canned(dir: &Path, replies: &[Value]) -> Vec<String> {
    let lines: Vec<String> = replies.iter().map(Value::to_string).collect();
    let file = dir.join("replies.jsonl");

    std::fs::write(&file, lines.join("\n") + "\n").unwrap();

    let file = file.to_str().unwrap();

    if cfg!(windows) {
        let script = format!(
            "[Console]::Error.WriteLine('warming up'); \
             foreach ($reply in [IO.File]::ReadAllLines('{file}')) {{ \
                 if ($null -eq [Console]::In.ReadLine()) {{ exit }}; \
                 [Console]::Out.WriteLine($reply) \
             }}"
        );

        return [
            "powershell.exe",
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &script,
        ]
        .map(String::from)
        .to_vec();
    }

    let script = "echo 'warming up' >&2; \
                  while IFS= read -r reply <&3; do \
                      IFS= read -r request || exit 0; \
                      printf '%s\\n' \"$reply\"; \
                  done 3< \"$1\"";

    ["sh", "-c", script, "sh", file].map(String::from).to_vec()
}

fn hello(id: i64) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": {
        "protocol": 1,
        "name": "canned",
        "options": [{"name": "effort", "type": "string"}],
    }})
}

fn answer(id: i64, text: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": {
        "message": {"role": "assistant", "content": [{"type": "text", "text": text}]},
        "stop": "end",
        "usage": {"input": 7, "output": 1, "cache_read": 3},
        "context_window": 1000,
    }})
}

fn bye(id: i64) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": {}})
}

fn quiet() -> Diagnostics {
    Arc::new(|_line: &str| {})
}

/// Asks `provider` to answer a conversation of one message.
async fn ask(provider: &dyn Provider) -> Result<String, ProviderError> {
    let messages = [Message {
        role: Role::User,
        content: vec![Block::Text {
            text: "hello".to_string(),
        }],
    }];

    let params = CompleteParams {
        model: "any",
        system: "Be brief.",
        messages: &messages,
        tools: &[],
        max_tokens: None,
        options: None,
    };

    let completion = provider.complete(params, &mut |_text: &str| {}).await?;

    assert_eq!(completion.stop, Stop::End);

    assert_eq!(
        completion.usage,
        Usage {
            input: 7,
            output: 1,
            cache_read: 3,
            cache_write: 0,
        }
    );

    assert_eq!(completion.context_window, Some(1000));

    match &completion.content[..] {
        [Block::Text { text }] => Ok(text.clone()),
        other => panic!("the answer is not one text: {other:?}"),
    }
}

/// Whether the process is still there.
#[cfg(unix)]
fn runs(pid: u32) -> bool {
    use nix::sys::signal::kill;
    use nix::unistd::Pid;

    kill(Pid::from_raw(pid.try_into().unwrap()), None).is_ok()
}

#[tokio::test]
async fn a_process_answers_over_its_stdin_and_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let command = canned(dir.path(), &[hello(1), answer(2, "Hello."), bye(3)]);
    let heard = Arc::new(Mutex::new(Vec::new()));
    let hearing = heard.clone();

    let diagnostics: Diagnostics = Arc::new(move |line: &str| {
        hearing.lock().unwrap().push(line.to_string());
    });

    let process = Process::start(&command, None, diagnostics).await.unwrap();

    assert_eq!(process.name(), "canned");
    assert_eq!(process.description().options[0].name, "effort");
    assert_eq!(process.config(), None);
    assert!(!process.exited());

    assert_eq!(ask(&process).await, Ok("Hello.".to_string()));

    let pid = process.pid().unwrap();

    // Closing asks the provider to shut down, and returns once it is gone.
    process.close().await;

    #[cfg(unix)]
    assert!(!runs(pid));

    assert!(pid > 0);
    assert_eq!(*heard.lock().unwrap(), ["warming up"]);
}

#[tokio::test]
async fn a_provider_lists_the_values_of_what_can_be_chosen() {
    let dir = tempfile::tempdir().unwrap();

    let listed = json!({"jsonrpc": "2.0", "id": 2, "result": {"values": [
        {"value": "small", "label": "Small"},
        {"value": "big", "description": "thinks for longer"},
    ]}});

    let refused = json!({"jsonrpc": "2.0", "id": 3, "error": {
        "code": -32603, "message": "not signed in",
    }});

    let command = canned(dir.path(), &[hello(1), listed, refused, bye(4)]);
    let pool = Pool::new(command, None, quiet());

    assert_eq!(
        pool.list("models").await,
        Ok(vec![
            Listing {
                value: "small".to_string(),
                label: "Small".to_string(),
                ..Listing::default()
            },
            Listing {
                value: "big".to_string(),
                description: "thinks for longer".to_string(),
                ..Listing::default()
            },
        ])
    );

    assert_eq!(
        pool.list("models").await,
        Err(ProviderError::Failed("not signed in".to_string()))
    );

    pool.close().await;
}

#[tokio::test]
async fn a_provider_that_cannot_start_says_why() {
    let missing = ["no-such-provider-here".to_string()];

    let Err(error) = Process::start(&missing, None, quiet()).await else {
        panic!("a program that is not there started");
    };

    assert!(
        error
            .to_string()
            .starts_with("start provider \"no-such-provider-here\": ")
    );

    let Err(error) = Process::start(&[], None, quiet()).await else {
        panic!("no program at all started");
    };

    assert_eq!(error.to_string(), "provider command is empty");

    // One that starts and ends without a word is not a provider.
    let dir = tempfile::tempdir().unwrap();
    let silent = canned(dir.path(), &[]);

    let Err(error) = Process::start(&silent, None, quiet()).await else {
        panic!("a program that said nothing was taken for a provider");
    };

    assert_eq!(
        error.to_string(),
        "initialize provider: the provider process exited"
    );
}

// Every request carries the whole conversation, so any process can answer
// it: one that died is replaced by the next request.
#[tokio::test]
async fn a_pool_replaces_a_process_that_died() {
    let dir = tempfile::tempdir().unwrap();

    // Each process answers one request and ends.
    let command = canned(dir.path(), &[hello(1), answer(2, "Hello.")]);
    let pool = Pool::new(command, None, quiet());

    assert_eq!(pool.description(), None);

    for _ in 0..3 {
        let mut answered = ask(&pool).await;

        // The request that finds the process just dead fails for a passing
        // reason, which is what makes sending it again right.
        for _ in 0..50 {
            if !matches!(answered, Err(ProviderError::Transient(_))) {
                break;
            }

            tokio::time::sleep(Duration::from_millis(20)).await;
            answered = ask(&pool).await;
        }

        assert_eq!(answered, Ok("Hello.".to_string()));
    }

    assert_eq!(pool.description().unwrap().options[0].name, "effort");
}

#[tokio::test]
async fn a_pool_that_was_closed_starts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let pool = Pool::new(canned(dir.path(), &[hello(1), bye(2)]), None, quiet());

    pool.ready().await.unwrap();
    pool.close().await;

    assert_eq!(
        ask(&pool).await,
        Err(ProviderError::Failed(
            "the provider was stopped".to_string()
        ))
    );
}
