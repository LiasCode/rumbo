//! The provider of the servers that speak OpenAI's APIs, as the host sees
//! it, against a server that answers as they do.

mod support;

use std::sync::atomic::{AtomicBool, Ordering};

use rumbo_providers::Which;
use serde_json::{Value, json};
use support::host::{Host, OVERFLOW, TRANSIENT, always, said};
use support::server::{Reply, Server, answer, events};

const MODEL: &str = "reasoner";

/// A provider started with the fields of `config` besides the address.
async fn started(server: &Server, home: &tempfile::TempDir, config: Value) -> Host {
    let mut host = Host::start(Which::OpenAi, home.path(), &[]);
    let mut fields = config;

    fields["base_url"] = json!(server.address);

    host.initialize(fields).await.unwrap();

    host
}

fn chunk(delta: Value) -> Value {
    json!({"choices": [{"index": 0, "delta": delta, "finish_reason": null}], "usage": null})
}

/// A conversation with all that one can have.
fn conversation() -> Value {
    let image = json!({"media_type": "image/png", "data": "AA=="});

    json!({
        "model": MODEL,
        "system": "be brief",
        "max_tokens": 500,
        "tools": [{"name": "bash", "description": "Run a command",
            "schema": {"type": "object", "properties": {"command": {"type": "string"}}}}],
        "messages": [
            {"role": "user", "content": [{"type": "text", "text": "list files"}]},
            {"role": "assistant", "content": [
                kept(MODEL, "rs_0"),
                kept("another", "rs_x"),
                {"type": "opaque", "data": {"type": "thinking", "signature": "sig"}},
                {"type": "tool_call", "id": "c0", "name": "bash", "args": {"command": "pwd"}},
                kept(MODEL, "rs_cut"),
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "id": "c0", "text": "/tmp", "images": [image]},
                {"type": "text", "text": "and now?", "images": [image]},
            ]},
        ],
    })
}

/// The reasoning of a model, as it is kept.
fn kept(model: &str, id: &str) -> Value {
    json!({"type": "opaque", "data": {"type": "openai.reasoning", "model": model, "item":
        {"type": "reasoning", "id": id, "summary": [], "encrypted_content": format!("enc-{id}")}}})
}

#[tokio::test]
async fn chat_completions_carry_the_conversation_and_stream_the_answer() {
    let server = Server::start(|_| {
        let pieces = [
            chunk(json!({"role": "assistant", "content": ""})),
            chunk(json!({"content": "Let me "})),
            chunk(json!({"content": "look."})),
            chunk(
                json!({"content": null, "tool_calls": [{"index": 0, "id": "c1",
                "type": "function", "function": {"name": "bash", "arguments": "{\"comm"}}]}),
            ),
            chunk(json!({"tool_calls": [{"index": 0, "function":
                {"arguments": "and\": \"ls\"}"}}]})),
            json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
            json!({"choices": [], "usage": {"prompt_tokens": 100, "completion_tokens": 7,
                "prompt_tokens_details": {"cached_tokens": 60}}}),
        ];

        // Some servers leave no line between the events.
        let written: String = pieces
            .iter()
            .map(|piece| format!("data: {piece}\r\n"))
            .collect();

        Reply::Whole(200, format!("{written}data: [DONE]\r\n"))
    })
    .await;

    let home = tempfile::tempdir().unwrap();

    let mut host = started(
        &server,
        &home,
        json!({"context_window": 8192, "effort": "low"}),
    )
    .await;

    let answer = host.complete(conversation()).await.unwrap();
    let sent = server.last("/chat/completions");
    let shown = json!({"type": "image_url", "image_url": {"url": "data:image/png;base64,AA=="}});

    assert_eq!(sent.key(), None);

    assert_eq!(
        sent.body,
        json!({
            "model": MODEL,
            "max_completion_tokens": 500,
            "reasoning_effort": "low",
            "stream": true,
            "stream_options": {"include_usage": true},
            "tools": [{"type": "function", "function": {
                "name": "bash", "description": "Run a command",
                "parameters": {"type": "object", "properties": {"command": {"type": "string"}}},
            }}],
            "messages": [
                {"role": "system", "content": "be brief"},
                {"role": "user", "content": "list files"},
                {"role": "assistant", "content": "", "tool_calls": [{"id": "c0",
                    "type": "function",
                    "function": {"name": "bash", "arguments": "{\"command\":\"pwd\"}"}}]},
                {"role": "tool", "tool_call_id": "c0", "content": "/tmp"},
                {"role": "user", "content": [
                    {"type": "text", "text": "The image(s) of the result of tool call c0:"},
                    shown,
                ]},
                {"role": "user", "content": [shown, {"type": "text", "text": "and now?"}]},
            ],
        })
    );

    assert_eq!(host.said, ["Let me ", "look."]);

    assert_eq!(
        answer,
        json!({
            "message": {"role": "assistant", "content": [
                {"type": "text", "text": "Let me look."},
                {"type": "tool_call", "id": "c1", "name": "bash", "args": {"command": "ls"}},
            ]},
            "stop": "tool_calls",
            "usage": {"input": 40, "output": 7, "cache_read": 60, "cache_write": 0},
            "context_window": 8192,
        })
    );
}

#[tokio::test]
async fn chat_completions_say_how_they_ended() {
    let finished = |reason: &str| json!({"choices": [{"delta": {}, "finish_reason": reason}]});

    for (pieces, stop, text) in [
        (
            vec![chunk(json!({"content": "half"})), finished("length")],
            "max_tokens",
            "half",
        ),
        (
            vec![chunk(json!({"refusal": "I cannot."})), finished("stop")],
            "refusal",
            "I cannot.",
        ),
        (
            vec![chunk(json!({"content": "ok"})), finished("stop")],
            "end",
            "ok",
        ),
    ] {
        let server = Server::start(move |_| events(&pieces)).await;
        let home = tempfile::tempdir().unwrap();
        let mut host = started(&server, &home, json!({})).await;
        let answer = host.complete(said(MODEL, "hi")).await.unwrap();

        assert_eq!(answer["stop"], stop);
        assert_eq!(answer["message"]["content"][0]["text"], text);

        // Nothing says the size of the context, and no effort was chosen.
        assert_eq!(answer.get("context_window"), None);
        assert_eq!(
            server
                .last("/chat/completions")
                .body
                .get("reasoning_effort"),
            None
        );
    }
}

#[tokio::test]
async fn a_failure_says_what_the_host_can_do() {
    let cases = [
        (
            Reply::Whole(429, "slow down\n".to_string()),
            TRANSIENT,
            "429 Too Many Requests: slow down",
        ),
        (
            answer(
                400,
                json!({"error": {"code": "context_length_exceeded",
                "message": "The maximum is 8192 tokens."}}),
            ),
            OVERFLOW,
            "400 Bad Request: The maximum is 8192 tokens.",
        ),
        (
            answer(404, json!({"error": {"message": "no such model"}})),
            -32603,
            "404 Not Found: no such model",
        ),
        (
            events(&[json!({"error": {"code": 502, "message": "upstream is down"}})]),
            -32603,
            "upstream is down",
        ),
        (
            events(&[json!({"error": {"code": "server_error", "message": "try later"}})]),
            TRANSIENT,
            "server_error: try later",
        ),
        (
            Reply::Whole(401, String::new()),
            -32603,
            "401 Unauthorized; no key was sent: set OPENAI_API_KEY, or store one with login",
        ),
    ];

    for (reply, code, message) in cases {
        let server = Server::start(move |_| reply.clone()).await;
        let home = tempfile::tempdir().unwrap();

        let failed = started(&server, &home, json!({}))
            .await
            .complete(said(MODEL, "hi"))
            .await
            .unwrap_err();

        assert_eq!(failed, (code, message.to_string()));
    }
}

#[tokio::test]
async fn responses_carry_the_whole_conversation() {
    let server = Server::start(|_| {
        events(&[
            json!({"type": "response.created",
                "response": {"status": "in_progress", "output": []}}),
            json!({"type": "response.output_text.delta", "output_index": 1, "delta": "Looking."}),
            json!({"type": "response.function_call_arguments.delta", "delta": "{\"comm"}),
            json!({"type": "response.completed", "response": {"status": "completed",
                "error": null, "incomplete_details": null,
                "output": [
                    {"type": "reasoning", "id": "rs_1", "summary": [],
                        "encrypted_content": "enc-1"},
                    {"type": "message", "id": "msg_1", "role": "assistant",
                        "content": [{"type": "output_text", "text": "Looking."}]},
                    {"type": "function_call", "id": "fc_1", "call_id": "call_2", "name": "bash",
                        "arguments": "{\"command\": \"ls\"}"},
                ],
                "usage": {"input_tokens": 100, "input_tokens_details": {"cached_tokens": 60},
                    "output_tokens": 9}}}),
        ])
    })
    .await;

    let home = tempfile::tempdir().unwrap();
    let mut host = started(&server, &home, json!({"api": "responses"})).await;
    let mut params = conversation();

    params["options"] = json!({"effort": "high"});

    let answer = host.complete(params).await.unwrap();
    let mut sent = server.last("/responses").body;
    let shown = json!({"type": "input_image", "image_url": "data:image/png;base64,AA=="});

    // What it is made of is for another test to check.
    let key = sent.as_object_mut().unwrap().remove("prompt_cache_key");

    assert_eq!(key.unwrap().as_str().unwrap().len(), 32);

    // Of the reasoning kept, what this model wrote and led to something is
    // all that goes back.
    assert_eq!(
        sent,
        json!({
            "model": MODEL,
            "instructions": "be brief",
            "max_output_tokens": 500,
            "reasoning": {"effort": "high"},
            "store": false,
            "include": ["reasoning.encrypted_content"],
            "stream": true,
            "tools": [{"type": "function", "name": "bash", "description": "Run a command",
                "parameters": {"type": "object", "properties": {"command": {"type": "string"}}},
                "strict": false}],
            "input": [
                {"type": "message", "role": "user", "content": "list files"},
                {"type": "reasoning", "id": "rs_0", "summary": [],
                    "encrypted_content": "enc-rs_0"},
                {"type": "function_call", "call_id": "c0", "name": "bash",
                    "arguments": "{\"command\":\"pwd\"}"},
                {"type": "function_call_output", "call_id": "c0",
                    "output": [{"type": "input_text", "text": "/tmp"}, shown]},
                {"type": "message", "role": "user",
                    "content": [shown, {"type": "input_text", "text": "and now?"}]},
            ],
        })
    );

    assert_eq!(host.said, ["Looking."]);

    assert_eq!(
        answer,
        json!({
            "message": {"role": "assistant", "content": [
                {"type": "opaque", "data": {"type": "openai.reasoning", "model": MODEL, "item":
                    {"type": "reasoning", "id": "rs_1", "summary": [],
                        "encrypted_content": "enc-1"}}},
                {"type": "text", "text": "Looking."},
                {"type": "tool_call", "id": "call_2", "name": "bash",
                    "args": {"command": "ls"}},
            ]},
            "stop": "tool_calls",
            "usage": {"input": 40, "output": 9, "cache_read": 60, "cache_write": 0},
        })
    );
}

#[tokio::test]
async fn each_option_goes_as_each_api_takes_it() {
    let server = Server::start(|sent| match sent.path.as_str() {
        "/responses" => {
            events(&[json!({"type": "response.completed", "response": {"output": []}})])
        }
        _ => events(&[chunk(json!({"content": "hi"}))]),
    })
    .await;

    let home = tempfile::tempdir().unwrap();
    let mut chat = started(&server, &home, json!({"api": "chat"})).await;
    let mut responses = started(&server, &home, json!({"api": "responses"})).await;

    for (options, in_chat, in_responses) in [
        (
            json!({"effort": "xhigh"}),
            Some(json!({"reasoning_effort": "xhigh"})),
            json!({"reasoning": {"effort": "xhigh"}}),
        ),
        (
            json!({"reasoning_mode": "pro", "reasoning_context": "all_turns"}),
            None,
            json!({"reasoning": {"mode": "pro", "context": "all_turns"}}),
        ),
        (
            json!({"reasoning_summary": "auto"}),
            None,
            json!({"reasoning": {"summary": "auto"}}),
        ),
        (
            json!({"verbosity": "low"}),
            Some(json!({"verbosity": "low"})),
            json!({"text": {"verbosity": "low"}}),
        ),
        (
            json!({"service_tier": "fast"}),
            Some(json!({"service_tier": "fast"})),
            json!({"service_tier": "fast"}),
        ),
        (
            json!({"cache_ttl": "12h"}),
            Some(json!({"prompt_cache_options": {"ttl": "12h"}})),
            json!({"prompt_cache_options": {"ttl": "12h"}}),
        ),
        (
            json!({"cache_ttl": "24h"}),
            Some(json!({"prompt_cache_retention": "24h"})),
            json!({"prompt_cache_retention": "24h"}),
        ),
        // 0 is a temperature, and not that none is chosen.
        (
            json!({"temperature": 0, "top_p": 0.5}),
            Some(json!({"temperature": 0.0, "top_p": 0.5})),
            json!({"temperature": 0.0, "top_p": 0.5}),
        ),
        (
            json!({"parallel_tools": false}),
            Some(json!({"parallel_tool_calls": false})),
            json!({"parallel_tool_calls": false}),
        ),
    ] {
        for (host, path, fields) in [
            (&mut chat, "/chat/completions", in_chat),
            (&mut responses, "/responses", Some(in_responses)),
        ] {
            let mut params = conversation();

            host.complete(params.clone()).await.unwrap();

            let mut expected = server.last(path).body;

            params["options"] = options.clone();

            let answer = host.complete(params).await;

            let Some(fields) = fields else {
                let (_, refused) = answer.unwrap_err();

                assert!(refused.contains("set api to responses"), "{refused}");
                continue;
            };

            answer.unwrap();

            for (name, value) in fields.as_object().unwrap() {
                expected[name] = value.clone();
            }

            assert_eq!(server.last(path).body, expected, "{path} {options}");
        }
    }
}

#[tokio::test]
async fn a_model_that_can_search_says_what_it_looks_for() {
    let search = json!({"type": "web_search_call", "id": "ws_1", "status": "completed",
        "action": {"type": "search", "queries": ["go release", "go 1.27"]}});
    let page = json!({"type": "web_search_call", "id": "ws_2", "status": "completed",
        "action": {"type": "open_page", "url": "https://go.dev/dl/"}});

    let server = Server::start({
        let (search, page) = (search.clone(), page.clone());

        // The event that ends it does not repeat what the answer holds.
        move |_| {
            events(&[
                json!({"type": "response.reasoning_summary_text.delta", "delta": "**Look"}),
                json!({"type": "response.reasoning_summary_text.delta", "delta": "ing**"}),
                json!({"type": "response.reasoning_summary_text.done", "text": "**Looking**"}),
                json!({"type": "response.output_item.done", "output_index": 0, "item": search}),
                json!({"type": "response.output_item.done", "output_index": 1, "item": page}),
                json!({"type": "response.output_text.delta", "delta": "1.27"}),
                json!({"type": "response.output_item.done", "output_index": 2, "item":
                    {"type": "message", "content": [{"type": "output_text", "text": "1.27"}]}}),
                json!({"type": "response.completed", "response": {"output": [],
                    "usage": {"input_tokens": 3000, "output_tokens": 50}}}),
            ])
        }
    })
    .await;

    let home = tempfile::tempdir().unwrap();

    let mut host = started(
        &server,
        &home,
        json!({"api": "responses", "web_search": true}),
    )
    .await;

    let mut params = said(MODEL, "which go is the latest?");
    let answer = host.complete(params.clone()).await.unwrap();

    assert_eq!(
        server.last("/responses").body["tools"],
        json!([{"type": "web_search", "user_location": {"type": "approximate"}}])
    );

    assert_eq!(host.said, ["1.27"]);
    assert_eq!(
        host.thought,
        "**Looking**\nweb search: go release; go 1.27\nweb page: https://go.dev/dl/\n"
    );

    // It read the conversation three times, and each counts, but the next
    // request takes one.
    assert_eq!(
        answer["usage"],
        json!({"input": 3000, "output": 50, "cache_read": 0, "cache_write": 0,
            "context": 1050})
    );

    // What it looked for goes back to it, and to no other model.
    let asked = |text: &str| json!({"type": "message", "role": "user", "content": text});
    let answered = json!({"type": "message", "role": "assistant", "content": "1.27"});

    params["messages"].as_array_mut().unwrap().extend([
        answer["message"].clone(),
        said(MODEL, "thanks")["messages"][0].clone(),
    ]);

    params["options"] = json!({"web_search_live": false, "web_search_context": "low",
        "web_search_budget": "unlimited", "web_domains": "go.dev, docs.rs",
        "web_blocked_domains": "example.com", "web_country": "ES"});

    for (model, searched) in [(MODEL, vec![search, page]), ("another", vec![])] {
        params["model"] = json!(model);

        host.complete(params.clone()).await.unwrap();

        let body = server.last("/responses").body;

        let expected: Vec<Value> = [asked("which go is the latest?")]
            .into_iter()
            .chain(searched)
            .chain([answered.clone(), asked("thanks")])
            .collect();

        assert_eq!(body["input"], json!(expected), "{model}");

        assert_eq!(
            body["tools"],
            json!([{"type": "web_search", "external_web_access": false,
                "search_context_size": "low", "return_token_budget": "unlimited",
                "user_location": {"type": "approximate", "country": "ES"},
                "filters": {"allowed_domains": ["go.dev", "docs.rs"],
                    "blocked_domains": ["example.com"]}}])
        );
    }

    // The other API has no such search.
    let (_, refused) = started(&server, &home, json!({"web_search": true}))
        .await
        .complete(said(MODEL, "hi"))
        .await
        .unwrap_err();

    assert!(refused.contains("set api to responses"), "{refused}");
}

// What a model says on the way to its answer goes back as that, and only to
// the model that said it.
#[tokio::test]
async fn a_text_goes_back_with_what_it_is_of_the_answer() {
    let server = Server::start(|_| {
        events(&[json!({"type": "response.completed", "response": {
            "output": [
                {"type": "message", "phase": "commentary",
                    "content": [{"type": "output_text", "text": "Looking."}]},
                {"type": "message", "phase": "final_answer",
                    "content": [{"type": "output_text", "text": "Done."}]},
            ],
            "usage": {"input_tokens": 100, "output_tokens": 9,
                "input_tokens_details": {"cached_tokens": 60, "cache_write_tokens": 30}},
        }})])
    })
    .await;

    let home = tempfile::tempdir().unwrap();
    let mut host = started(&server, &home, json!({"api": "responses"})).await;
    let mut params = said(MODEL, "list files");
    let answer = host.complete(params.clone()).await.unwrap();

    assert_eq!(
        answer["usage"],
        json!({"input": 10, "output": 9, "cache_read": 60, "cache_write": 30})
    );

    params["messages"].as_array_mut().unwrap().extend([
        answer["message"].clone(),
        json!({"role": "user", "content": [{"type": "text", "text": "and now?"}]}),
    ]);

    let said = |text: &str, phase: Option<&str>| match phase {
        Some(phase) => {
            json!({"type": "message", "role": "assistant", "content": text, "phase": phase})
        }
        None => json!({"type": "message", "role": "assistant", "content": text}),
    };

    for (model, looking, done) in [
        (MODEL, Some("commentary"), Some("final_answer")),
        ("another", None, None),
    ] {
        params["model"] = json!(model);

        host.complete(params.clone()).await.unwrap();

        assert_eq!(
            server.last("/responses").body["input"].as_array().unwrap()[1..3],
            [said("Looking.", looking), said("Done.", done)],
            "{model}"
        );
    }
}

#[tokio::test]
async fn it_lists_what_can_be_chosen() {
    let server = Server::start(|_| {
        answer(
            200,
            json!({"data": [{"id": "new"}, {"id": "old", "shutdown_date": "2027-03-01"}]}),
        )
    })
    .await;

    let home = tempfile::tempdir().unwrap();
    let mut host = started(&server, &home, json!({})).await;

    assert_eq!(
        host.request("invoke", json!({"name": "models"}))
            .await
            .unwrap(),
        json!({"values": [
            {"value": "new"}, {"value": "old", "description": "shuts down on 2027-03-01"},
        ]})
    );

    let efforts = host
        .request("invoke", json!({"name": "efforts"}))
        .await
        .unwrap();

    let efforts: Vec<&Value> = efforts["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|effort| &effort["value"])
        .collect();

    assert_eq!(
        efforts,
        ["none", "minimal", "low", "medium", "high", "xhigh", "max"]
    );
}

// A conversation has one name for the server's cache as long as it goes on,
// and another one when it is started over.
#[tokio::test]
async fn a_conversation_keeps_its_name_in_the_cache() {
    let server = Server::start(|_| {
        events(&[json!({"type": "response.completed", "response": {"output": []}})])
    })
    .await;

    let home = tempfile::tempdir().unwrap();
    let user = |text: &str| json!({"role": "user", "content": [{"type": "text", "text": text}]});

    let more = [
        json!({"role": "assistant", "content":
            [{"type": "tool_call", "id": "c1", "name": "bash", "args": {}}]}),
        json!({"role": "user", "content":
            [{"type": "tool_result", "id": "c1", "text": "done"}]}),
    ];

    let mut names = Vec::new();

    for (first, length) in [("a task", 0), ("a task", 2), ("another", 0)] {
        // Each in a process of its own, as a session that is continued is.
        let mut host = started(&server, &home, json!({"api": "responses"})).await;
        let mut params = said(MODEL, first);

        params["messages"] = [user(first)]
            .into_iter()
            .chain(more[..length].iter().cloned())
            .collect();

        host.complete(params).await.unwrap();

        names.push(server.last("/responses").body["prompt_cache_key"].clone());
    }

    assert_eq!(names[0], names[1]);
    assert_ne!(names[0], names[2]);
}

#[tokio::test]
async fn a_model_that_does_not_reason_is_asked_for_no_reasoning() {
    let server = Server::start(|sent| {
        if sent.body.get("include").is_some() {
            return answer(
                400,
                json!({"error": {"message":
                    "Encrypted content is not supported with this model."}}),
            );
        }

        events(&[
            json!({"type": "response.completed", "response": {"output": [
            {"type": "message", "content": [{"type": "output_text", "text": "hi"}]}]}}),
        ])
    })
    .await;

    let home = tempfile::tempdir().unwrap();
    let mut host = started(&server, &home, json!({"api": "responses"})).await;

    for _ in 0..2 {
        let answer = host.complete(said("plain", "hi")).await.unwrap();

        assert_eq!(answer["message"]["content"][0]["text"], "hi");
    }

    let asked: Vec<bool> = server
        .sent()
        .iter()
        .map(|sent| sent.body.get("include").is_some())
        .collect();

    assert_eq!(asked, [true, false, false]);
}

#[tokio::test]
async fn responses_say_how_they_ended() {
    let cases: [(Value, Result<&str, i64>); 6] = [
        (
            json!({"type": "response.incomplete", "response": {
                "incomplete_details": {"reason": "max_output_tokens"}, "output": []}}),
            Ok("max_tokens"),
        ),
        (
            json!({"type": "response.completed", "response": {"output": [{"type": "message",
                "content": [{"type": "refusal", "refusal": "I cannot."}]}]}}),
            Ok("refusal"),
        ),
        (
            json!({"type": "response.failed", "response": {"output": [], "error":
                {"code": "context_length_exceeded", "message": "It does not fit."}}}),
            Err(OVERFLOW),
        ),
        (
            json!({"type": "error", "code": "rate_limit_exceeded", "message": "Slow down."}),
            Err(TRANSIENT),
        ),
        (
            json!({"type": "response.failed", "response": {"output": [], "error": null}}),
            Err(-32603),
        ),
        // The connection ends before the answer does.
        (
            json!({"type": "response.output_text.delta", "delta": "par"}),
            Err(TRANSIENT),
        ),
    ];

    for (event, ended) in cases {
        let told = event.to_string();
        let server = Server::start(move |_| events(std::slice::from_ref(&event))).await;
        let home = tempfile::tempdir().unwrap();

        let answer = started(&server, &home, json!({"api": "responses"}))
            .await
            .complete(said(MODEL, "hi"))
            .await;

        match ended {
            Ok(stop) => assert_eq!(answer.unwrap()["stop"], stop, "{told}"),
            Err(code) => assert_eq!(answer.unwrap_err().0, code, "{told}"),
        }
    }
}

#[tokio::test]
async fn it_says_every_default_and_refuses_what_it_does_not_have() {
    let home = tempfile::tempdir().unwrap();
    let mut host = Host::start(Which::OpenAi, home.path(), &[]);

    // Nothing is asked of it before it starts.
    assert!(
        host.complete(said(MODEL, "hi"))
            .await
            .unwrap_err()
            .1
            .contains("before initialize")
    );

    let hello = host
        .initialize(json!({"base_url": "http://localhost:11434/v1", "api": ""}))
        .await
        .unwrap();

    assert_eq!(
        hello["config"],
        json!({"base_url": "http://localhost:11434/v1", "api_key_env": "OPENAI_API_KEY",
            "context_window": 0, "api": "chat", "effort": "", "reasoning_mode": "",
            "reasoning_context": "", "reasoning_summary": "", "verbosity": "",
            "service_tier": "", "cache_ttl": "", "parallel_tools": true, "web_search": false,
            "web_search_live": true, "web_search_context": "", "web_search_budget": "",
            "web_domains": "", "web_blocked_domains": "", "web_country": ""})
    );

    // Each field can be set, so each is described, the effort as an option.
    let described: Vec<&Value> = ["fields", "options"]
        .iter()
        .flat_map(|list| hello[*list].as_array().unwrap())
        .inspect(|choice| assert!(choice.get("default").is_some(), "{choice}"))
        .map(|choice| &choice["name"])
        .collect();

    for field in hello["config"].as_object().unwrap().keys() {
        assert!(described.iter().any(|name| *name == field), "{field}");
    }

    let (_, refused) = host
        .initialize(json!({"api": "completions"}))
        .await
        .unwrap_err();

    assert_eq!(
        refused,
        "invalid config: api is chat or responses, not \"completions\""
    );
}

#[tokio::test]
async fn login_keeps_a_key_for_its_server() {
    static ASKED: AtomicBool = AtomicBool::new(false);

    let server = Server::start(|sent| match (sent.path.as_str(), sent.key()) {
        ("/models", Some("Bearer good-key")) => {
            ASKED.store(true, Ordering::Relaxed);

            answer(
                200,
                json!({"object": "list", "data": [{"id": "qwen"}, {"id": "llama"}]}),
            )
        }
        ("/models", _) => answer(401, json!({"error": {"message": "Incorrect API key"}})),
        _ => events(&[chunk(json!({"content": "hi"}))]),
    })
    .await;

    let home = tempfile::tempdir().unwrap();
    let mut host = started(&server, &home, json!({"api_key_env": "LOCAL_KEY"})).await;

    // Requests go without a key when there is none, as local servers take
    // them.
    host.complete(said(MODEL, "hi")).await.unwrap();

    assert_eq!(server.last("/chat/completions").key(), None);
    assert!(
        host.invoke("account")
            .await
            .unwrap()
            .contains("no key in LOCAL_KEY, or stored by login; requests go without one")
    );

    host.answer = always("good-key");
    host.invoke("login").await.unwrap();

    assert!(ASKED.load(Ordering::Relaxed));

    host.complete(said(MODEL, "hi")).await.unwrap();

    assert_eq!(
        server.last("/chat/completions").key(),
        Some("Bearer good-key")
    );

    assert_eq!(
        host.request("invoke", json!({"name": "models"}))
            .await
            .unwrap(),
        json!({"values": [{"value": "qwen"}, {"value": "llama"}]})
    );
}
