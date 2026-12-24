//! The provider of the Claude API, as the host sees it, against a server
//! that answers as the API does.

mod support;

use rumbo_providers::Which;
use serde_json::{Value, json};
use support::host::{Host, OVERFLOW, TRANSIENT, always, said};
use support::server::{self, Reply, Sent, Server, answer, events};
use support::soon;

const MODEL: &str = "claude-opus-5-5";
const KEY: &[(&str, &str)] = &[("ANTHROPIC_API_KEY", "env-key")];

/// The events of an answer with the blocks given, each as it starts and
/// with what is added to it.
fn answered(blocks: &[(Value, Vec<Value>)], stop: &str) -> Vec<Value> {
    let mut events = vec![
        json!({"type": "message_start", "message": {
            "id": "msg_1", "type": "message", "role": "assistant", "content": [],
            "stop_reason": null,
            "usage": {"input_tokens": 12, "output_tokens": 1,
                "cache_read_input_tokens": 300, "cache_creation_input_tokens": 20},
        }}),
        json!({"type": "ping"}),
    ];

    for (index, (block, deltas)) in blocks.iter().enumerate() {
        events.push(json!({"type": "content_block_start", "index": index, "content_block": block}));

        events.extend(
            deltas.iter().map(
                |delta| json!({"type": "content_block_delta", "index": index, "delta": delta}),
            ),
        );

        events.push(json!({"type": "content_block_stop", "index": index}));
    }

    events.push(json!({"type": "message_delta",
        "delta": {"stop_reason": stop, "stop_sequence": null}, "usage": {"output_tokens": 25}}));
    events.push(json!({"type": "message_stop"}));

    events
}

fn text(written: &str) -> (Value, Vec<Value>) {
    (
        json!({"type": "text", "text": ""}),
        vec![json!({"type": "text_delta", "text": written})],
    )
}

/// What the API says of a model, or that there is none to ask about.
fn model(sent: &Sent) -> Option<Reply> {
    (sent.path == format!("/v1/models/{MODEL}")).then(|| {
        answer(
            200,
            json!({"type": "model", "id": MODEL, "max_input_tokens": 1_000_000}),
        )
    })
}

async fn started(server: &Server, home: &tempfile::TempDir) -> Host {
    let mut host = Host::start(Which::Anthropic, home.path(), KEY);

    host.initialize(json!({"base_url": server.address}))
        .await
        .unwrap();

    host
}

#[tokio::test]
async fn a_conversation_goes_whole_and_its_answer_comes_back() {
    let server = Server::start(|sent| {
        model(sent).unwrap_or_else(|| {
            events(&answered(
                &[
                    (
                        json!({"type": "thinking", "thinking": "", "signature": "", "new": 1}),
                        vec![json!({"type": "signature_delta", "signature": "sig-abc"})],
                    ),
                    text("Checking."),
                    (
                        json!({"type": "tool_use", "id": "toolu_1", "name": "bash", "input": {}}),
                        vec![
                            json!({"type": "input_json_delta", "partial_json": "{\"command\":"}),
                            json!({"type": "input_json_delta", "partial_json": " \"ls\"}"}),
                        ],
                    ),
                ],
                "tool_use",
            ))
        })
    })
    .await;

    let home = tempfile::tempdir().unwrap();
    let mut host = Host::start(Which::Anthropic, home.path(), KEY);

    host.initialize(json!({"base_url": server.address, "effort": "high"}))
        .await
        .unwrap();

    let image = json!({"media_type": "image/png", "data": "AA=="});

    let answer = host
        .complete(json!({
            "model": MODEL,
            "system": "be brief",
            "max_tokens": 0,
            "tools": [{"name": "bash", "description": "run", "schema": {
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "properties": {"command": {"$ref": "#/$defs/command"}},
                "additionalProperties": false,
                "$defs": {"command": {"type": "string"}},
            }}],
            "messages": [
                {"role": "user", "content": [
                    {"type": "text", "text": "list files", "images": [image]},
                ]},
                {"role": "assistant", "content": [
                    // As the rumbo written in Go keeps one that is empty.
                    {"type": "opaque", "data": {"type": "thinking", "signature": "sig-old"}},
                    {"type": "opaque", "data": {"type": "redacted_thinking", "data": "xyz"}},
                    {"type": "opaque", "data": {"type": "openai.reasoning", "item": {}}},
                    {"type": "tool_call", "id": "toolu_0", "name": "bash",
                        "args": {"command": "pwd"}},
                    {"type": "tool_call", "id": "toolu_x", "name": "bash", "args": "{\"comm"},
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "id": "toolu_0", "text": "/tmp", "images": [image]},
                    {"type": "tool_result", "id": "toolu_x", "text": "not JSON", "is_error": true},
                ]},
            ],
        }))
        .await
        .unwrap();

    let sent = server.last("/v1/messages");

    let shown = json!({"type": "image",
        "source": {"type": "base64", "media_type": "image/png", "data": "AA=="}});

    assert_eq!(sent.key(), Some("Bearer env-key"));
    assert_eq!(sent.headers["anthropic-version"], "2026-10-21");

    assert_eq!(
        sent.body,
        json!({
            "model": MODEL,
            "max_tokens": 64000,
            "system": "be brief",
            "cache_control": {"type": "ephemeral"},
            "output_config": {"effort": "high"},
            "stream": true,
            "tools": [{"name": "bash", "description": "run", "eager_input_streaming": true,
                "input_schema": {
                    "type": "object",
                    "properties": {"command": {"$ref": "#/$defs/command"}},
                    "additionalProperties": false,
                    "$defs": {"command": {"type": "string"}},
                }}],
            "messages": [
                {"role": "user", "content": [shown, {"type": "text", "text": "list files"}]},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "", "signature": "sig-old"},
                    {"type": "redacted_thinking", "data": "xyz"},
                    {"type": "tool_use", "id": "toolu_0", "name": "bash",
                        "input": {"command": "pwd"}},
                    {"type": "tool_use", "id": "toolu_x", "name": "bash", "input": {}},
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_0",
                        "content": [{"type": "text", "text": "/tmp"}, shown]},
                    {"type": "tool_result", "tool_use_id": "toolu_x", "is_error": true,
                        "content": [{"type": "text", "text": "not JSON"}]},
                ]},
            ],
        })
    );

    assert_eq!(host.said, ["Checking."]);

    // Reasoning is kept as it came, also what is not known of it.
    assert_eq!(
        answer,
        json!({
            "message": {"role": "assistant", "content": [
                {"type": "opaque", "data":
                    {"type": "thinking", "thinking": "", "signature": "sig-abc", "new": 1}},
                {"type": "text", "text": "Checking."},
                {"type": "tool_call", "id": "toolu_1", "name": "bash", "args": {"command": "ls"}},
            ]},
            "stop": "tool_calls",
            "usage": {"input": 12, "output": 25, "cache_read": 300, "cache_write": 20},
            "context_window": 1_000_000,
        })
    );

    host.shutdown().await;
}

// The start of a request is what the API keeps in its cache, so it is the
// same to the byte as long as the conversation is.
#[tokio::test]
async fn a_request_is_the_same_each_time_and_the_window_is_asked_once() {
    let server =
        Server::start(|sent| model(sent).unwrap_or_else(|| events(&answered(&[], "end_turn"))))
            .await;

    let home = tempfile::tempdir().unwrap();
    let mut host = started(&server, &home).await;

    for _ in 0..3 {
        let answer = host.complete(said(MODEL, "hi")).await.unwrap();

        assert_eq!(answer["context_window"], 1_000_000);
        assert_eq!(answer["stop"], "end");
    }

    let sent = server.sent();

    let bodies: Vec<&str> = sent
        .iter()
        .filter(|sent| sent.path == "/v1/messages")
        .map(|sent| sent.written.as_str())
        .collect();

    assert_eq!(bodies.len(), 3);
    assert!(bodies.iter().all(|body| *body == bodies[0]));
    assert_eq!(sent.len() - bodies.len(), 1);
}

#[tokio::test]
async fn an_answer_says_how_it_ended() {
    for (reason, stop) in [
        ("end_turn", "end"),
        ("max_tokens", "max_tokens"),
        ("model_context_window_exceeded", "max_tokens"),
        ("refusal", "refusal"),
    ] {
        let server = Server::start(move |_| {
            events(&answered(
                &[(
                    json!({"type": "tool_use", "id": "t", "name": "write", "input": {}}),
                    vec![json!({"type": "input_json_delta", "partial_json": "{\"text\": \"ha"})],
                )],
                reason,
            ))
        })
        .await;

        let home = tempfile::tempdir().unwrap();
        let answer = started(&server, &home)
            .await
            .complete(said(MODEL, "hi"))
            .await
            .unwrap();

        assert_eq!(answer["stop"], stop, "{reason}");

        // Arguments that were cut travel as a string, for the host to
        // refuse them.
        assert_eq!(answer["message"]["content"][0]["args"], "{\"text\": \"ha");

        // The server does not say the size of the context.
        assert_eq!(answer.get("context_window"), None);
    }
}

#[tokio::test]
async fn a_failure_says_what_the_host_can_do() {
    let error = |message: &str| json!({"error": {"message": message}});

    let half = answered(&[text("par")], "end_turn");
    let half = server::written(&half[..4]);

    let cases = [
        (
            answer(529, error("Overloaded")),
            TRANSIENT,
            "529: Overloaded",
        ),
        (
            answer(429, error("Slow down")),
            TRANSIENT,
            "429 Too Many Requests: Slow down",
        ),
        (
            answer(400, error("prompt is too long: 12 tokens > 10 maximum")),
            OVERFLOW,
            "400 Bad Request: prompt is too long: 12 tokens > 10 maximum",
        ),
        (
            answer(401, error("invalid x-api-key")),
            -32603,
            "401 Unauthorized: invalid x-api-key",
        ),
        (
            Reply::Whole(502, "<html>bad gateway</html>".to_string()),
            TRANSIENT,
            "502 Bad Gateway: <html>bad gateway</html>",
        ),
        (
            events(&[json!({"type": "error",
                "error": {"type": "overloaded_error", "message": "Overloaded"}})]),
            TRANSIENT,
            "overloaded_error: Overloaded",
        ),
        // The connection is lost in the middle, and who lost it says how.
        (Reply::Cut(half), TRANSIENT, ""),
    ];

    for (reply, code, message) in cases {
        let server = Server::start(move |_| reply.clone()).await;
        let home = tempfile::tempdir().unwrap();

        let (failed, said) = started(&server, &home)
            .await
            .complete(said(MODEL, "hi"))
            .await
            .unwrap_err();

        assert_eq!(failed, code, "{said}");

        if !message.is_empty() {
            assert_eq!(said, message);
        }
    }
}

#[tokio::test]
async fn a_server_that_is_not_there_may_come_back() {
    let home = tempfile::tempdir().unwrap();
    let mut host = Host::start(Which::Anthropic, home.path(), KEY);

    host.initialize(json!({"base_url": "http://127.0.0.1:1"}))
        .await
        .unwrap();

    let (code, said) = host.complete(said(MODEL, "hi")).await.unwrap_err();

    assert_eq!(code, TRANSIENT);
    assert!(said.contains("127.0.0.1:1"), "{said}");
    assert!(!said.contains("env-key"), "{said}");
}

#[tokio::test]
async fn a_request_that_is_cancelled_is_let_go() {
    let server = Server::start(|_| Reply::Never).await;
    let home = tempfile::tempdir().unwrap();
    let mut host = started(&server, &home).await;
    let id = host.send("complete", said(MODEL, "hi")).await;

    soon(async {
        while server.sent().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await;

    host.notify("cancel", json!({"id": id})).await;

    assert_eq!(host.answered(id).await.unwrap_err().1, "cancelled");

    soon(async {
        while server.left() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await;

    host.shutdown().await;
}

#[tokio::test]
async fn it_describes_itself_and_takes_the_options_it_describes() {
    let server = Server::start(|sent| match sent.path.as_str() {
        "/v1/models?limit=1000" => answer(
            200,
            json!({"data": [{"id": MODEL, "display_name": "Claude Opus 5.5",
                "max_input_tokens": 1_000_000, "max_tokens": 128_000, "lifecycle": "deprecated",
                "retires_at": "2027-01-22T00:00:00Z",
                "capabilities": {
                    "effort": {"supported": true, "low": {"supported": true},
                        "high": {"supported": true}, "xhigh": null, "max": {"supported": false}},
                    "thinking": {"supported": true, "types": {
                        "adaptive": {"supported": true}, "enabled": {"supported": false}}},
                }}],
                "has_more": true, "first_id": MODEL, "last_id": MODEL}),
        ),
        "/v1/models?limit=1000&after_id=claude-opus-5-5" => answer(
            200,
            json!({"data": [{"id": "claude-haiku-5-5", "display_name": "Claude Haiku 5.5"}],
                "has_more": false}),
        ),
        _ => events(&answered(&[], "end_turn")),
    })
    .await;

    let home = tempfile::tempdir().unwrap();
    let mut host = Host::start(Which::Anthropic, home.path(), KEY);

    let hello = host
        .initialize(json!({"base_url": server.address, "effort": "low"}))
        .await
        .unwrap();

    assert_eq!(hello["protocol"], 1);
    assert_eq!(hello["name"], "anthropic");
    assert_eq!(
        hello["config"],
        json!({"base_url": server.address, "inference_geo": "", "effort": "low",
            "thinking": "", "thinking_budget": 0, "speed": "", "fallback": "", "task_budget": 0,
            "cache_ttl": "", "service_tier": "", "parallel_tools": true})
    );
    assert_eq!(hello["model"]["values"], "models");
    assert_eq!(hello["options"][0]["name"], "effort");
    assert_eq!(hello["options"][0]["type"], "string");
    assert_eq!(hello["options"][0]["default"], "");

    let functions: Vec<&Value> = hello["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|function| &function["name"])
        .collect();

    assert_eq!(functions, ["models", "login", "logout", "account"]);

    assert_eq!(
        host.request("invoke", json!({"name": "models"}))
            .await
            .unwrap(),
        json!({"values": [
            {"value": MODEL, "label": "Claude Opus 5.5",
                "description": "context 1M; answer 128k; effort low, high; thinking adaptive; \
                                deprecated, retires on 2027-01-22"},
            {"value": "claude-haiku-5-5", "label": "Claude Haiku 5.5"},
        ]})
    );

    // What is chosen for a request wins over the configuration, and an
    // empty effort is none chosen.
    for (options, effort) in [
        (json!({"effort": "max"}), "max"),
        (json!({"effort": ""}), "low"),
        (json!({}), "low"),
        (Value::Null, "low"),
    ] {
        let mut params = said(MODEL, "hi");

        params["options"] = options;

        host.complete(params).await.unwrap();

        assert_eq!(
            server.last("/v1/messages").body["output_config"],
            json!({"effort": effort})
        );
    }

    let mut params = said(MODEL, "hi");

    params["options"] = json!({"temperature": 2});

    let (_, refused) = host.complete(params).await.unwrap_err();

    assert!(refused.starts_with("invalid options: "), "{refused}");
    assert!(host.invoke("dance").await.unwrap_err().1.contains("dance"));
}

#[tokio::test]
async fn each_option_goes_as_the_api_takes_it() {
    let server = Server::start(|_| events(&answered(&[], "end_turn"))).await;
    let home = tempfile::tempdir().unwrap();
    let mut host = Host::start(Which::Anthropic, home.path(), KEY);

    host.initialize(json!({"base_url": server.address, "inference_geo": "us"}))
        .await
        .unwrap();

    let mut params = said(MODEL, "hi");

    params["tools"] = json!([{"name": "bash", "schema": {}}]);

    host.complete(params.clone()).await.unwrap();

    let plain = server.last("/v1/messages");

    assert_eq!(plain.body["inference_geo"], "us");
    assert!(!plain.headers.contains_key("anthropic-beta"));

    for (options, fields, preview) in [
        (
            json!({"thinking": "adaptive"}),
            json!({"thinking": {"type": "adaptive"}}),
            None,
        ),
        // A budget is only of the thinking that takes one.
        (
            json!({"thinking": "disabled", "thinking_budget": 2000}),
            json!({"thinking": {"type": "disabled"}}),
            None,
        ),
        (
            json!({"thinking": "enabled", "thinking_budget": 2000}),
            json!({"thinking": {"type": "enabled", "budget_tokens": 2000}}),
            None,
        ),
        (
            json!({"speed": "fast"}),
            json!({"speed": "fast"}),
            Some("fast-mode-2026-02-01"),
        ),
        (
            json!({"task_budget": 50000}),
            json!({"output_config": {"task_budget": {"type": "tokens", "total": 50000}}}),
            Some("task-budgets-2026-03-13"),
        ),
        (
            json!({"fallback": "default"}),
            json!({"fallbacks": "default"}),
            Some("server-side-fallback-2026-07-01"),
        ),
        (
            json!({"fallback": "claude-a, claude-b", "speed": "fast"}),
            json!({"fallbacks": [{"model": "claude-a"}, {"model": "claude-b"}], "speed": "fast"}),
            Some("server-side-fallback-2026-07-01,fast-mode-2026-02-01"),
        ),
        (
            json!({"cache_ttl": "1h"}),
            json!({"cache_control": {"type": "ephemeral", "ttl": "1h"}}),
            None,
        ),
        (
            json!({"service_tier": "standard_only"}),
            json!({"service_tier": "standard_only"}),
            None,
        ),
        (
            json!({"parallel_tools": false}),
            json!({"tool_choice": {"type": "auto", "disable_parallel_tool_use": true}}),
            None,
        ),
    ] {
        params["options"] = options.clone();

        host.complete(params.clone()).await.unwrap();

        let sent = server.last("/v1/messages");
        let mut expected = plain.body.clone();

        for (name, value) in fields.as_object().unwrap() {
            expected[name] = value.clone();
        }

        assert_eq!(sent.body, expected, "{options}");
        assert_eq!(
            sent.headers.get("anthropic-beta").map(String::as_str),
            preview,
            "{options}"
        );
    }

    params["options"] = json!({"thinking": "enabled"});

    let (_, refused) = host.complete(params).await.unwrap_err();

    assert!(refused.contains("set thinking_budget"), "{refused}");
}

// The model that takes over goes on from the text alone, and the API takes
// back nothing else of what the one that declined wrote.
#[tokio::test]
async fn an_answer_another_model_took_over_goes_back_as_the_api_takes_it() {
    let mark = json!({"type": "fallback", "from": {"model": MODEL}, "to": {"model": "claude-b"},
        "trigger": {"type": "refusal", "category": "cyber"}});

    let thinking = |signature: &str| {
        (
            json!({"type": "thinking", "thinking": "", "signature": signature}),
            vec![],
        )
    };

    let blocks = [
        thinking("sig-a"),
        text("Let me "),
        (
            json!({"type": "tool_use", "id": "toolu_a", "name": "bash", "input": {}}),
            vec![],
        ),
        (mark.clone(), vec![]),
        thinking("sig-b"),
        text("look."),
    ];

    let server = Server::start(move |_| events(&answered(&blocks, "end_turn"))).await;
    let home = tempfile::tempdir().unwrap();
    let mut host = started(&server, &home).await;
    let mut params = said(MODEL, "hi");

    let answer = host.complete(params.clone()).await.unwrap();

    let kept = json!({"type": "thinking", "thinking": "", "signature": "sig-b"});

    assert_eq!(
        answer["message"]["content"],
        json!([
            {"type": "text", "text": "Let me "},
            {"type": "opaque", "data": mark},
            {"type": "opaque", "data": kept},
            {"type": "text", "text": "look."},
        ])
    );

    // The mark needs the preview also when no model can take over now.
    params["messages"].as_array_mut().unwrap().extend([
        answer["message"].clone(),
        json!({"role": "user", "content": [{"type": "text", "text": "go on"}]}),
    ]);

    host.complete(params).await.unwrap();

    let sent = server.last("/v1/messages");

    assert_eq!(
        sent.body["messages"][1]["content"],
        json!([
            {"type": "text", "text": "Let me "}, mark, kept, {"type": "text", "text": "look."},
        ])
    );
    assert_eq!(
        sent.headers["anthropic-beta"],
        "server-side-fallback-2026-07-01"
    );
}

#[tokio::test]
async fn login_keeps_a_key_that_works() {
    let server = Server::start(|sent| match (sent.path.as_str(), sent.key()) {
        ("/v1/messages", Some("Bearer good-key" | "Bearer env-key"))
        | ("/v1/models?limit=1", Some("Bearer good-key")) => events(&answered(&[], "end_turn")),
        _ => answer(
            401,
            json!({"error": {"type": "authentication_error", "message": "invalid x-api-key"}}),
        ),
    })
    .await;

    let home = tempfile::tempdir().unwrap();
    let address = &server.address;
    let mut host = Host::start(Which::Anthropic, home.path(), &[("ANTHROPIC_API_KEY", "")]);

    // The address comes from the environment when it is not configured, and
    // one written with a "/" at the end is the same.
    host.initialize(json!({"base_url": format!("{address}/")}))
        .await
        .unwrap();

    assert!(
        host.invoke("account")
            .await
            .unwrap()
            .contains("no key in ANTHROPIC_API_KEY or ANTHROPIC_AUTH_TOKEN, or stored by login")
    );

    let (_, refused) = host.complete(said(MODEL, "hi")).await.unwrap_err();

    assert!(
        refused.contains("no key was sent: set ANTHROPIC_API_KEY"),
        "{refused}"
    );

    // One the API does not take is not kept, and neither is none.
    host.answer = always("bad-key");

    let (_, refused) = host.invoke("login").await.unwrap_err();

    assert!(
        refused.starts_with("the key was not stored: 401"),
        "{refused}"
    );

    host.answer = always(" \n");

    assert!(host.invoke("login").await.is_err());
    assert!(!home.path().join("credentials").exists());

    host.answer = always("  good-key\n");

    let told = host.invoke("login").await.unwrap();

    assert!(
        told.starts_with(&format!("logged in to {address}; ")),
        "{told}"
    );
    assert_eq!(host.said, ["checking the key"]);

    host.complete(said(MODEL, "hi")).await.unwrap();

    assert_eq!(server.last("/v1/messages").key(), Some("Bearer good-key"));
    assert!(
        host.invoke("account")
            .await
            .unwrap()
            .contains("using the key login stored")
    );

    // The key of the environment comes first, where there is one.
    let mut other = Host::start(
        Which::Anthropic,
        home.path(),
        &[KEY[0], ("ANTHROPIC_BASE_URL", address)],
    );

    other.initialize(json!({})).await.unwrap();
    other.complete(said(MODEL, "hi")).await.unwrap();

    assert_eq!(server.last("/v1/messages").key(), Some("Bearer env-key"));
    assert!(
        other
            .invoke("account")
            .await
            .unwrap()
            .contains("ANTHROPIC_API_KEY from the environment, which comes before")
    );

    // It is gone for both.
    assert!(other.invoke("logout").await.unwrap().contains("is removed"));
    assert!(
        host.invoke("logout")
            .await
            .unwrap()
            .contains("no key is stored")
    );
}
