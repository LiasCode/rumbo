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
            "thinking": "", "thinking_budget": 0, "thinking_display": "", "speed": "",
            "fallback": "", "task_budget": 0, "cache_ttl": "", "service_tier": "",
            "parallel_tools": true, "web_search": false, "web_fetch": false,
            "web_max_uses": 0, "web_fetch_tokens": 25000, "web_domains": "",
            "web_blocked_domains": "", "web_country": ""})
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

    let bash = &plain.body["tools"][0];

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
        // What is shown is of a thinking, which is then said to be there.
        (
            json!({"thinking_display": "summarized"}),
            json!({"thinking": {"type": "adaptive", "display": "summarized"}}),
            None,
        ),
        (
            json!({"thinking": "adaptive", "thinking_display": "titles"}),
            json!({"thinking": {"type": "adaptive", "display": "titles"}}),
            Some("thinking-display-titles-2026-12-01"),
        ),
        (
            json!({"thinking_display": "updates"}),
            json!({"thinking": {"type": "adaptive", "display": "updates"}}),
            Some("thinking-display-updates-2026-08-18"),
        ),
        (
            json!({"thinking": "disabled", "thinking_display": "titles"}),
            json!({"thinking": {"type": "disabled"}}),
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
        (
            json!({"web_search": true}),
            json!({"tools": [bash, {"type": "web_search_20250305", "name": "web_search"}]}),
            None,
        ),
        // A page is cut unless a person says otherwise.
        (
            json!({"web_fetch": true}),
            json!({"tools": [bash, {"type": "web_fetch_20250910", "name": "web_fetch",
                "max_content_tokens": 25000}]}),
            None,
        ),
        (
            json!({"web_fetch": true, "web_fetch_tokens": 0}),
            json!({"tools": [bash, {"type": "web_fetch_20250910", "name": "web_fetch"}]}),
            None,
        ),
        (
            json!({"web_search": true, "web_fetch": true, "web_max_uses": 5,
                "web_fetch_tokens": 9000, "web_domains": "go.dev, docs.rs",
                "web_country": "ES"}),
            json!({"tools": [
                bash,
                {"type": "web_search_20250305", "name": "web_search", "max_uses": 5,
                    "allowed_domains": ["go.dev", "docs.rs"],
                    "user_location": {"type": "approximate", "country": "ES"}},
                {"type": "web_fetch_20250910", "name": "web_fetch", "max_uses": 5,
                    "max_content_tokens": 9000, "allowed_domains": ["go.dev", "docs.rs"]},
            ]}),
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
// back nothing else of what the one that declined wrote, but for the tools
// it ran.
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
        served("srv_a", "web_search", "{}"),
        (found("srv_a"), vec![]),
        served("srv_cut", "web_search", "{\"que"),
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
    let call = json!({"type": "server_tool_use", "id": "srv_a", "name": "web_search", "input": {}});

    assert_eq!(
        answer["message"]["content"],
        json!([
            {"type": "text", "text": "Let me "},
            opaque(&call),
            opaque(&found("srv_a")),
            opaque(&mark),
            opaque(&kept),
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
            {"type": "text", "text": "Let me "}, call, found("srv_a"), mark, kept,
            {"type": "text", "text": "look."},
        ])
    );
    assert_eq!(
        sent.headers["anthropic-beta"],
        "server-side-fallback-2026-07-01"
    );
}

/// What the model thinks, as it comes when it is shown.
fn thought(pieces: &[&str]) -> (Value, Vec<Value>) {
    let deltas = pieces
        .iter()
        .map(|piece| json!({"type": "thinking_delta", "thinking": piece}));

    (
        json!({"type": "thinking", "thinking": "", "signature": "sig"}),
        deltas.collect(),
    )
}

/// The call of a tool the API runs.
fn served(id: &str, name: &str, input: &str) -> (Value, Vec<Value>) {
    (
        json!({"type": "server_tool_use", "id": id, "name": name, "input": {}}),
        vec![json!({"type": "input_json_delta", "partial_json": input})],
    )
}

/// What a search found.
fn found(id: &str) -> Value {
    json!({"type": "web_search_tool_result", "tool_use_id": id, "content": [
        {"type": "web_search_result", "url": "https://www.go.dev/dl/", "title": "Go",
            "encrypted_content": "enc", "page_age": null}]})
}

fn opaque(data: &Value) -> Value {
    json!({"type": "opaque", "data": data})
}

/// A conversation that goes on after `answer` with a message of `content`.
fn after(answer: &Value, content: Value) -> Value {
    let mut params = said(MODEL, "hi");

    params["messages"].as_array_mut().unwrap().extend([
        answer["message"].clone(),
        json!({"role": "user", "content": content}),
    ]);

    params
}

#[tokio::test]
async fn what_the_model_thinks_and_searches_is_told_and_goes_back() {
    let cited = json!({"type": "web_search_result_location", "url": "https://www.go.dev/dl/",
        "title": "Go", "encrypted_index": "idx", "cited_text": "go1.27.5"});

    let blocks = [
        thought(&["I should ", "look."]),
        served("srv_1", "web_search", "{\"query\": \"go release\"}"),
        (found("srv_1"), vec![]),
        text("The latest is "),
        (
            json!({"type": "text", "text": "", "citations": []}),
            vec![
                json!({"type": "text_delta", "text": "Go 1.27.5"}),
                json!({"type": "citations_delta", "citation": cited}),
                json!({"type": "citations_delta", "citation": cited}),
            ],
        ),
        text("."),
    ];

    let server = Server::start(move |_| events(&answered(&blocks, "end_turn"))).await;
    let home = tempfile::tempdir().unwrap();
    let mut host = Host::start(Which::Anthropic, home.path(), KEY);

    host.initialize(json!({"base_url": server.address, "web_search": true}))
        .await
        .unwrap();

    let answer = host.complete(said(MODEL, "hi")).await.unwrap();

    let read = "The latest is Go 1.27.5 ([go.dev](https://www.go.dev/dl/)).";

    assert_eq!(host.thought, "I should look.\nweb search: go release\n");
    assert_eq!(host.said.concat(), read);

    let thinking = json!({"type": "thinking", "thinking": "I should look.", "signature": "sig"});
    let call = json!({"type": "server_tool_use", "id": "srv_1", "name": "web_search",
        "input": {"query": "go release"}});

    let texts = json!([
        {"type": "text", "text": "The latest is "},
        {"type": "text", "text": "Go 1.27.5", "citations": [cited, cited]},
        {"type": "text", "text": "."},
    ]);

    assert_eq!(
        answer["message"]["content"],
        json!([
            opaque(&thinking),
            opaque(&call),
            opaque(&found("srv_1")),
            opaque(&json!({"type": "anthropic.cited", "blocks": texts})),
            {"type": "text", "text": read},
        ])
    );

    // It all goes back as it came, also when it cannot search any more.
    let mut params = after(&answer, json!([{"type": "text", "text": "thanks"}]));

    params["options"] = json!({"web_search": false});

    host.complete(params).await.unwrap();

    assert_eq!(
        server.last("/v1/messages").body["messages"][1]["content"],
        json!([thinking, call, found("srv_1"), texts[0], texts[1], texts[2]])
    );
}

// The usage of an answer is the sum of what the model read each time, and the
// conversation takes what it read the last.
#[tokio::test]
async fn what_a_conversation_takes_is_what_the_model_read_last() {
    let search = || served("srv_1", "web_search", "{\"query\": \"go\"}");
    let page = || (found("srv_1"), vec![]);

    let call = || {
        (
            json!({"type": "tool_use", "id": "toolu_1", "name": "bash", "input": {}}),
            vec![],
        )
    };

    // It read 332 tokens the first time.
    for (read, blocks, context) in [
        (332, vec![text("Hi.")], Value::Null),
        (
            332 + 5000,
            vec![search(), page(), text("Found.")],
            json!(5025),
        ),
        // Two searches at once are one round.
        (
            332 + 5000,
            vec![search(), search(), page(), page(), text("Found.")],
            json!(5025),
        ),
        // It grew as much each time.
        (
            332 + 1332 + 2332,
            vec![search(), page(), search(), page(), text("Found.")],
            json!(2357),
        ),
        // What a call of before found was there the first time.
        (332, vec![page(), text("Found.")], json!(357)),
        // The API did not run this one yet.
        (332, vec![search(), call()], json!(357)),
    ] {
        let mut told = answered(&blocks, "end_turn");
        let last = told.len() - 2;

        told[last]["usage"] = json!({"input_tokens": read - 320, "output_tokens": 25});

        let server = Server::start(move |_| events(&told)).await;
        let home = tempfile::tempdir().unwrap();
        let mut host = started(&server, &home).await;
        let answer = host.complete(said(MODEL, "hi")).await.unwrap();

        assert_eq!(answer["usage"]["context"], context, "{read}");
    }
}

// When the API says what the model read each time, nothing is worked out.
#[tokio::test]
async fn what_the_model_read_each_time_is_taken_as_the_api_says_it() {
    let mut told = answered(
        &[
            served("srv_1", "web_search", "{\"query\": \"go\"}"),
            (found("srv_1"), vec![]),
            text("Found."),
        ],
        "end_turn",
    );

    let reading = |input: u64| {
        json!({"type": "message", "input_tokens": input,
        "output_tokens": 10, "cache_read_input_tokens": 300, "cache_creation_input_tokens": 0})
    };

    let last = told.len() - 2;

    told[last]["usage"] = json!({"input_tokens": 4100, "output_tokens": 20,
        "cache_read_input_tokens": 600, "cache_creation_input_tokens": 0,
        "iterations": [reading(100), reading(4000), {"type": "compaction", "input_tokens": 9}]});

    let server = Server::start(move |_| events(&told)).await;
    let home = tempfile::tempdir().unwrap();
    let mut host = started(&server, &home).await;
    let answer = host.complete(said(MODEL, "hi")).await.unwrap();

    assert_eq!(
        answer["usage"],
        json!({"input": 4100, "output": 20, "cache_read": 600, "cache_write": 0,
            "context": 4310})
    );
}

// The API runs a call that has no result when it goes on with the answer,
// and refuses one it does not go on with.
#[tokio::test]
async fn a_call_the_api_did_not_run_goes_back_only_to_be_run() {
    let blocks = [
        served("srv_1", "web_fetch", "{\"url\": \"https://go.dev/dl/\"}"),
        (
            json!({"type": "tool_use", "id": "toolu_1", "name": "bash", "input": {}}),
            vec![],
        ),
    ];

    let server = Server::start(move |_| events(&answered(&blocks, "tool_use"))).await;
    let home = tempfile::tempdir().unwrap();
    let mut host = started(&server, &home).await;
    let mut params = said(MODEL, "hi");

    params["options"] = json!({"web_fetch": true});

    let answer = host.complete(params).await.unwrap();

    assert_eq!(host.thought, "web page: https://go.dev/dl/\n");

    let result = json!({"type": "tool_result", "id": "toolu_1", "text": "ok"});
    let words = json!({"type": "text", "text": "wait"});

    for (content, can_fetch, goes_back) in [
        (json!([result]), true, true),
        (json!([result]), false, false),
        (json!([result, words]), true, false),
    ] {
        let mut params = after(&answer, content.clone());

        params["options"] = json!({"web_fetch": can_fetch});

        host.complete(params).await.unwrap();

        let sent = server.last("/v1/messages").body["messages"][1]["content"].clone();
        let kinds: Vec<&Value> = sent
            .as_array()
            .unwrap()
            .iter()
            .map(|block| &block["type"])
            .collect();

        let expected: &[&str] = if goes_back {
            &["server_tool_use", "tool_use"]
        } else {
            &["tool_use"]
        };

        assert_eq!(kinds, expected, "{content} {can_fetch}");
    }
}

#[tokio::test]
async fn an_answer_that_is_paused_goes_on() {
    let first = [
        served("srv_1", "web_search", "{\"query\": \"one\"}"),
        (found("srv_1"), vec![]),
    ];

    let server = Server::start(move |sent| {
        let is_first = sent.body["messages"].as_array().unwrap().len() == 1;

        events(&if is_first {
            answered(&first, "pause_turn")
        } else {
            answered(&[text("Done.")], "end_turn")
        })
    })
    .await;

    let home = tempfile::tempdir().unwrap();
    let mut host = started(&server, &home).await;
    let answer = host.complete(said(MODEL, "hi")).await.unwrap();

    let call = json!({"type": "server_tool_use", "id": "srv_1", "name": "web_search",
        "input": {"query": "one"}});

    assert_eq!(
        server.last("/v1/messages").body["messages"][1],
        json!({"role": "assistant", "content": [call, found("srv_1")]})
    );

    assert_eq!(
        answer["message"]["content"],
        json!([opaque(&call), opaque(&found("srv_1")), {"type": "text", "text": "Done."}])
    );

    assert_eq!(answer["stop"], "end");

    // Both requests are paid, and the last says what the conversation takes.
    assert_eq!(
        answer["usage"],
        json!({"input": 24, "output": 50, "cache_read": 600, "cache_write": 40,
            "context": 357})
    );
}

#[tokio::test]
async fn an_answer_that_is_always_paused_ends() {
    let server = Server::start(|_| events(&answered(&[text("a")], "pause_turn"))).await;
    let home = tempfile::tempdir().unwrap();
    let mut host = started(&server, &home).await;
    let answer = host.complete(said(MODEL, "hi")).await.unwrap();

    assert_eq!(answer["stop"], "max_tokens");
    assert_eq!(host.said.concat(), "a".repeat(11));
}

// The newest models check that what came before a thinking is what it was,
// which it is not once a session goes on with other tools.
#[tokio::test]
async fn a_thinking_the_api_does_not_take_back_is_left_out() {
    let thinking = json!({"type": "thinking", "thinking": "", "signature": "sig"});

    let server = Server::start({
        let thinking = thinking.clone();

        move |sent| {
            let sends_it = sent.body["messages"][1]["content"][0] == thinking;
            let binding = &sent.body["thinking"]["block_binding"]["prefix_mismatch_behavior"];

            if sends_it && binding != "drop_block" {
                return answer(
                    400,
                    json!({"error": {"message": "messages.1.content.0: Invalid `signature` in \
                        `thinking` block. The block is bound to a different conversation."}}),
                );
            }

            events(&answered(&[text("ok")], "end_turn"))
        }
    })
    .await;

    let home = tempfile::tempdir().unwrap();
    let before = json!({"message": {"role": "assistant",
        "content": [opaque(&thinking), {"type": "text", "text": "Hello."}]}});

    for (chosen, sent_thinking, preview) in [
        (
            "",
            json!({"type": "adaptive",
                "block_binding": {"prefix_mismatch_behavior": "drop_block"}}),
            Some("thinking-binding-controls-2026-08-01"),
        ),
        ("disabled", json!({"type": "disabled"}), None),
    ] {
        let mut host = started(&server, &home).await;
        let asked = server.sent().len();
        let mut params = after(&before, json!([{"type": "text", "text": "go on"}]));

        params["options"] = json!({"thinking": chosen});

        for _ in 0..2 {
            host.complete(params.clone()).await.unwrap();
        }

        let sent = server.last("/v1/messages");

        assert_eq!(sent.body["thinking"], sent_thinking);
        assert_eq!(
            sent.headers.get("anthropic-beta").map(String::as_str),
            preview
        );

        // It is refused once, and not asked again.
        let asked = server.sent()[asked..]
            .iter()
            .filter(|sent| sent.path == "/v1/messages")
            .count();

        assert_eq!(asked, 3, "{chosen}");
    }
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
