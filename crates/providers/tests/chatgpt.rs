//! The provider of the ChatGPT plans, as the host sees it, against a server
//! that does what OpenAI's do.

mod support;

use std::io;
use std::sync::Arc;

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD as BASE64;
use chrono::{TimeDelta, Utc};
use rumbo_credentials::{Grant, Registration, Store};
use rumbo_providers::{Addresses, Place, Which};
use rumbo_signin::Browser;
use serde_json::{Value, json};
use support::host::{Host, TRANSIENT, said};
use support::openai::{CLIENT, EMAIL, OpenAi, RESOURCE, SCOPES, SUBJECT};
use support::server::{Reply, Server, answer};
use support::soon;
use tempfile::TempDir;

const MODEL: &str = "gpt-a";
const USAGE: &str = "https://chatgpt.com/settings/usage";

/// A browser that goes where it is sent, and where that sends it.
fn browser() -> Browser {
    Arc::new(|address| {
        let address = address.to_string();

        tokio::spawn(async move { reqwest::get(address).await.map(|_| ()) });

        Ok(())
    })
}

/// A computer that has none.
fn no_browser() -> Browser {
    Arc::new(|_| Err(io::ErrorKind::NotFound.into()))
}

async fn started(openai: &OpenAi, home: &TempDir, browser: Browser, config: Value) -> Host {
    let place = Place {
        credentials: home.path().join("credentials"),
        environment: Arc::new(|_| None),
        browser,
        chatgpt: Addresses {
            issuer: openai.server.address.clone(),
            api: format!("{}/v1", openai.server.address),
        },
    };

    let mut host = Host::of(Which::ChatGpt, place);

    host.initialize(config).await.unwrap();

    host
}

/// One whose person signed in.
async fn signed_in(openai: &OpenAi, home: &TempDir) -> Host {
    let mut host = started(openai, home, browser(), json!({})).await;

    host.invoke("login").await.unwrap();

    host
}

fn store(home: &TempDir) -> Store {
    Store::new(&home.path().join("credentials"), "chatgpt")
}

fn grant(home: &TempDir) -> Option<Grant> {
    store(home).grant(RESOURCE).unwrap()
}

/// Changes the sign-in that is kept.
fn change(home: &TempDir, change: impl FnOnce(&mut Grant)) -> Grant {
    let mut kept = grant(home).unwrap();

    change(&mut kept);

    store(home)
        .hold()
        .unwrap()
        .set_grant(RESOURCE, Some(kept.clone()))
        .unwrap();

    kept
}

/// The tokens the requests for an answer were sent with.
fn tokens(openai: &OpenAi) -> Vec<String> {
    let asked = openai.asked();

    asked
        .iter()
        .map(|sent| sent.key().unwrap().replace("Bearer ", ""))
        .collect()
}

#[tokio::test]
async fn signing_in_keeps_what_lets_rumbo_use_the_plan() {
    let openai = OpenAi::start().await;
    let home = tempfile::tempdir().unwrap();
    let mut host = started(&openai, &home, browser(), json!({})).await;

    let text = host.invoke("login").await.unwrap();

    assert!(text.contains("You're using your ChatGPT plan"), "{text}");
    assert!(text.contains(EMAIL) && text.contains(USAGE), "{text}");

    let kept = grant(&home).unwrap();
    let known = store(&home).registration(RESOURCE).unwrap();

    assert_eq!(
        (kept.subject.as_str(), kept.email.as_str()),
        (SUBJECT, EMAIL)
    );
    assert_eq!(known.client_id, CLIENT);
    assert!(is_opaque(&known.host_id), "{}", known.host_id);

    // Nothing that signs in was said.
    for secret in [&kept.access_token, &kept.refresh_token, &kept.id_token] {
        assert!(!text.contains(secret) && !host.said.concat().contains(secret));
    }

    let first = openai.state().authorized[0].clone();

    for (name, expected) in [
        ("client_id", "dynamic_agent_client"),
        ("agent_name_hint", "rumbo"),
        ("scope", SCOPES),
        ("resource", RESOURCE),
        ("response_type", "code"),
        ("code_challenge_method", "S256"),
        ("ext_agent_host_id", &known.host_id),
    ] {
        assert_eq!(first[name], expected, "{name}");
    }

    let redirect = &first["redirect_uri"];

    assert!(redirect.starts_with("http://127.0.0.1:"), "{redirect}");
    assert!(redirect.ends_with("/auth/callback"), "{redirect}");

    // Signing in again is of the same installation, and offers the same
    // account.
    host.invoke("login").await.unwrap();

    let again = openai.state().authorized[1].clone();

    assert_eq!(again["client_id"], CLIENT);
    assert_eq!(again["login_hint"], EMAIL);
    assert_eq!(again["ext_agent_host_id"], known.host_id);
    assert!(!again.contains_key("agent_name_hint"));

    let account = host.invoke("account").await.unwrap();

    assert!(
        account.contains(EMAIL) && account.contains(USAGE),
        "{account}"
    );
}

/// Whether a name is a random UUID, which says nothing of who has it.
fn is_opaque(name: &str) -> bool {
    let Some(id) = name.strip_prefix("urn:uuid:") else {
        return false;
    };

    let lengths: Vec<usize> = id.split('-').map(str::len).collect();

    lengths == [8, 4, 4, 4, 12] && id.as_bytes()[14] == b'4'
}

/// The address the person was told to open.
fn told(said: &[String]) -> String {
    let said = said.join("\n");
    let start = said.find("http://").unwrap();

    said[start..].lines().next().unwrap().to_string()
}

#[tokio::test]
async fn an_address_that_is_pasted_finishes_the_sign_in() {
    let openai = Arc::new(OpenAi::start().await);
    let home = tempfile::tempdir().unwrap();
    let mut host = started(&openai, &home, no_browser(), json!({})).await;

    host.answer = Box::new({
        let openai = openai.clone();

        move |said| format!("  {}\n", openai.agree(&told(said)))
    });

    host.invoke("login").await.unwrap();

    assert!(
        host.said.concat().contains("could not open a browser"),
        "{:?}",
        host.said
    );

    let kept = grant(&home).unwrap();

    // The address of another sign-in is not this one's.
    host.answer = Box::new(|_| "http://127.0.0.1:1/auth/callback?code=x&state=other".to_string());

    let (_, why) = host.invoke("login").await.unwrap_err();

    assert!(why.contains("not of this sign-in"), "{why}");
    assert!(grant(&home).unwrap() == kept, "the sign-in changed");
}

#[tokio::test]
async fn a_sign_in_the_person_does_not_finish_changes_nothing() {
    let openai = OpenAi::start().await;
    let home = tempfile::tempdir().unwrap();
    let mut host = started(&openai, &home, no_browser(), json!({})).await;

    host.answer = Box::new(|said| {
        let address = reqwest::Url::parse(&told(said)).unwrap();
        let state = address.query_pairs().find(|(name, _)| name == "state");

        format!(
            "http://127.0.0.1:1/auth/callback?error=access_denied&state={}",
            state.unwrap().1
        )
    });

    let (_, why) = host.invoke("login").await.unwrap_err();

    assert!(why.contains("declined in the browser"), "{why}");
    assert!(grant(&home).is_none());

    // One that does not let rumbo use the plan is no use to it.
    openai.state().without_plan = true;

    let mut host = started(&openai, &home, browser(), json!({})).await;
    let (_, why) = host.invoke("login").await.unwrap_err();

    assert!(
        why.contains("did not let rumbo use your ChatGPT plan"),
        "{why}"
    );
    assert!(grant(&home).is_none());
}

#[tokio::test]
async fn who_signed_in_is_proven() {
    let openai = OpenAi::start().await;
    let home = tempfile::tempdir().unwrap();
    let mut host = started(&openai, &home, browser(), json!({})).await;
    let past = Utc::now().timestamp() - 3600;

    for claims in [
        json!({"iss": "https://elsewhere"}),
        json!({"aud": "oaiapp_other"}),
        json!({"aud": [CLIENT, "oaiapp_other"]}),
        json!({"azp": "oaiapp_other"}),
        json!({"nonce": "another sign-in"}),
        json!({"exp": past}),
        json!({"iat": null}),
        json!({"sub": ""}),
    ] {
        openai.state().claims = claims.clone();

        let (_, why) = host.invoke("login").await.unwrap_err();

        assert!(why.contains("could not be verified"), "{claims}: {why}");
        assert!(grant(&home).is_none(), "{claims}");
    }

    openai.state().claims = json!({});

    let forgeries: [fn(String) -> String; 3] = [
        // The signature of nothing.
        |proof| format!("{}.c2lnbmF0dXJl", proof.rsplit_once('.').unwrap().0),
        // A way of signing that is none.
        |proof| format!("eyJhbGciOiJub25lIn0.{}", proof.split_once('.').unwrap().1),
        // Other claims, with the signature of the ones there were.
        |proof| {
            let parts: Vec<&str> = proof.split('.').collect();
            let claims = String::from_utf8(BASE64.decode(parts[1]).unwrap()).unwrap();
            let others = BASE64.encode(claims.replace(EMAIL, "another@example.com"));

            format!("{}.{others}.{}", parts[0], parts[2])
        },
    ];

    for forge in forgeries {
        openai.state().forge = Some(forge);

        let (_, why) = host.invoke("login").await.unwrap_err();

        assert!(why.contains("could not be verified"), "{why}");
        assert!(grant(&home).is_none());
    }
}

#[tokio::test]
async fn requests_use_the_plan_and_renew_the_sign_in() {
    let openai = OpenAi::start().await;
    let home = tempfile::tempdir().unwrap();
    let mut host = signed_in(&openai, &home).await;

    let before = change(&home, |grant| {
        grant.expires_at = Some(Utc::now() + TimeDelta::seconds(30));
    });

    // About to expire, it is renewed before the request.
    let mut request = said(MODEL, "hello");

    request["max_tokens"] = json!(4096);

    let completed = host.complete(request.clone()).await.unwrap();

    assert_eq!(completed["message"]["content"][0]["text"], "Hi");
    assert_eq!(host.said, ["Hi"]);

    let renewed = grant(&home).unwrap();

    assert_ne!(renewed.access_token, before.access_token);
    assert_ne!(renewed.refresh_token, before.refresh_token);
    assert_eq!(tokens(&openai), [renewed.access_token.as_str()]);

    let body = &openai.asked()[0].body;

    assert_eq!(body["store"], false);
    assert_eq!(body["stream"], true);
    // What is not in the input is not kept in the cache.
    assert!(body.get("instructions").is_none(), "{body}");
    assert_eq!(
        body["input"],
        json!([
            {"type": "message", "role": "developer", "content": "be brief"},
            {"type": "message", "role": "user", "content": "hello"},
        ])
    );
    assert!(body.get("max_output_tokens").is_none(), "{body}");

    // Once the server does not take it, it is renewed and the request sent
    // again.
    openai.state().valid.remove(&renewed.access_token);
    host.complete(request).await.unwrap();

    let last = grant(&home).unwrap().access_token;

    assert_eq!(
        tokens(&openai),
        [
            renewed.access_token.clone(),
            renewed.access_token,
            last.clone()
        ]
    );
}

#[tokio::test]
async fn requests_at_once_renew_the_sign_in_once() {
    let openai = OpenAi::start().await;
    let home = tempfile::tempdir().unwrap();

    // As two sessions do, each with a process of the provider.
    let mut one = signed_in(&openai, &home).await;
    let mut another = started(&openai, &home, no_browser(), json!({})).await;

    change(&home, |grant| grant.expires_at = Some(Utc::now()));
    openai.state().slow = true;

    one.send("complete", said(MODEL, "one")).await;
    one.send("complete", said(MODEL, "two")).await;

    let third = another.send("complete", said(MODEL, "three")).await;

    another.answered(third).await.unwrap();

    // The two of one process end in any order, which the host of the tests
    // does not read: what they were sent with says it.
    soon(async {
        while openai.asked().len() < 3 {
            tokio::task::yield_now().await;
        }
    })
    .await;

    let kept = grant(&home).unwrap().access_token;

    assert_eq!(tokens(&openai), [kept.clone(), kept.clone(), kept]);
}

#[tokio::test]
async fn cancelling_a_request_does_not_lose_the_sign_in_it_was_renewing() {
    let openai = OpenAi::start().await;
    let home = tempfile::tempdir().unwrap();
    let mut host = signed_in(&openai, &home).await;

    change(&home, |grant| grant.expires_at = Some(Utc::now()));
    openai.state().slow = true;

    let is_renewing = || {
        let sent = openai.server.sent();

        sent.iter()
            .any(|sent| sent.written.contains("grant_type=refresh_token"))
    };

    let id = host.send("complete", said(MODEL, "hello")).await;

    soon(async {
        while !is_renewing() {
            tokio::task::yield_now().await;
        }
    })
    .await;

    host.notify("cancel", json!({"id": id})).await;

    assert_eq!(host.answered(id).await.unwrap_err().1, "cancelled");

    // The token that renews was used, so the next request needs what it
    // gave.
    host.complete(said(MODEL, "hello")).await.unwrap();

    assert_eq!(tokens(&openai), [grant(&home).unwrap().access_token]);
}

#[tokio::test]
async fn a_sign_in_is_not_renewed_before_the_server_takes_it() {
    let openai = OpenAi::start().await;
    let home = tempfile::tempdir().unwrap();
    let mut host = signed_in(&openai, &home).await;

    let kept = change(&home, |grant| {
        grant.expires_at = Some(Utc::now() + TimeDelta::seconds(30));
        grant.refresh_after = Some(Utc::now() + TimeDelta::seconds(3600));
    });

    // It is used while it lasts.
    host.complete(said(MODEL, "hello")).await.unwrap();

    assert_eq!(tokens(&openai), [kept.access_token]);

    change(&home, |grant| grant.expires_at = None);

    let (code, why) = host.complete(said(MODEL, "hello")).await.unwrap_err();

    assert_eq!(code, TRANSIENT);
    assert!(why.contains("cannot be renewed yet"), "{why}");
    assert!(grant(&home).is_some());
}

#[tokio::test]
async fn a_sign_in_that_is_over_asks_to_sign_in_again() {
    let openai = OpenAi::start().await;
    let home = tempfile::tempdir().unwrap();
    let mut host = signed_in(&openai, &home).await;

    change(&home, |grant| {
        grant.expires_at = Some(Utc::now());
        grant.refresh_token = "refresh-used".to_string();
    });

    let (code, why) = host.complete(said(MODEL, "hello")).await.unwrap_err();

    assert_ne!(code, TRANSIENT);
    assert!(why.contains("/login signs in again"), "{why}");
    assert!(!why.contains("refresh-used"), "{why}");
    assert!(grant(&home).is_none());

    let (_, why) = host.complete(said(MODEL, "hello")).await.unwrap_err();

    assert!(why.contains("not signed in to ChatGPT"), "{why}");
}

#[tokio::test]
async fn a_renewal_for_another_account_ends_the_sign_in() {
    let openai = OpenAi::start().await;
    let home = tempfile::tempdir().unwrap();
    let mut host = signed_in(&openai, &home).await;

    change(&home, |grant| grant.expires_at = Some(Utc::now()));
    openai.state().claims = json!({"sub": "user-2"});

    let (_, why) = host.complete(said(MODEL, "hello")).await.unwrap_err();

    assert!(why.contains("/login signs in again"), "{why}");
    assert!(openai.asked().is_empty() && grant(&home).is_none());
}

#[tokio::test]
async fn what_the_plan_does_not_let_is_said() {
    let openai = OpenAi::start().await;
    let home = tempfile::tempdir().unwrap();
    let mut host = signed_in(&openai, &home).await;

    let sharing = |code: &str| json!({"error": {"code": format!("subscription_sharing_{code}"), "message": "why"}});

    for (status, said_by_it, is_transient, expected) in [
        (429, sharing("usage_limit_exceeded"), false, USAGE),
        (503, sharing("usage_unavailable"), true, "could not check"),
        (
            403,
            sharing("user_not_eligible"),
            false,
            "cannot be used here",
        ),
        (
            400,
            sharing("unsupported_capability"),
            false,
            "does not take part",
        ),
        (
            503,
            json!({"error": {"code": "elsewhere", "message": "why"}}),
            true,
            "why",
        ),
        (400, json!({"detail": "a word"}), false, "a word"),
    ] {
        openai.state().refusal = Some(answer(status, said_by_it.clone()));

        let before = openai.asked().len();
        let (code, why) = host.complete(said(MODEL, "hello")).await.unwrap_err();

        assert_eq!(code == TRANSIENT, is_transient, "{said_by_it}: {why}");
        assert!(why.contains(expected), "{said_by_it}: {why}");
        assert_eq!(openai.asked().len(), before + 1, "{said_by_it}");
    }
}

#[tokio::test]
async fn a_conversation_is_not_taken_anywhere_else() {
    let openai = OpenAi::start().await;
    let home = tempfile::tempdir().unwrap();
    let mut host = signed_in(&openai, &home).await;
    let elsewhere = Server::start(|_| answer(200, json!({}))).await;

    openai.state().refusal = Some(Reply::Elsewhere(elsewhere.address.clone()));

    let (_, why) = host.complete(said(MODEL, "hello")).await.unwrap_err();

    assert!(why.contains("302"), "{why}");
    assert!(elsewhere.sent().is_empty(), "{:?}", elsewhere.sent());
}

#[tokio::test]
async fn a_request_names_its_conversation_for_the_cache() {
    let openai = OpenAi::start().await;
    let home = tempfile::tempdir().unwrap();
    let mut host = signed_in(&openai, &home).await;
    let mut conversation = said(MODEL, "list files");

    host.complete(conversation.clone()).await.unwrap();

    // So does the one that is sent again with the sign-in renewed.
    let token = grant(&home).unwrap().access_token;

    openai.state().valid.remove(&token);

    conversation["messages"].as_array_mut().unwrap().extend([
        json!({"role": "assistant", "content": [
            {"type": "tool_call", "id": "c1", "name": "bash", "args": {}}]}),
        json!({"role": "user", "content": [{"type": "tool_result", "id": "c1", "text": "a b"}]}),
    ]);

    host.complete(conversation).await.unwrap();

    let asked = openai.asked();
    let key = asked[0].body["prompt_cache_key"].as_str().unwrap();

    assert!(!key.is_empty());
    assert_eq!(asked.len(), 3);

    for sent in &asked {
        assert_eq!(sent.headers["session_id"], key);
        assert_eq!(sent.body["prompt_cache_key"], key);
    }
}

#[tokio::test]
async fn the_effort_is_the_chosen_one_or_the_configured_one() {
    let openai = OpenAi::start().await;
    let home = tempfile::tempdir().unwrap();
    let config = json!({"effort": "low", "context_window": 1000});
    let mut host = started(&openai, &home, browser(), config).await;

    host.invoke("login").await.unwrap();

    for (options, expected) in [
        (Value::Null, "low"),
        (json!({"effort": ""}), "low"),
        (json!({"effort": "high"}), "high"),
    ] {
        let mut request = said(MODEL, "hello");

        request["options"] = options.clone();

        let completed = host.complete(request).await.unwrap();
        let sent = openai.asked().pop().unwrap();

        assert_eq!(sent.body["reasoning"]["effort"], expected, "{options}");
        assert_eq!(completed["context_window"], 1000);
    }
}

#[tokio::test]
async fn the_models_are_the_ones_the_plan_lists() {
    let openai = OpenAi::start().await;
    let home = tempfile::tempdir().unwrap();
    let mut host = signed_in(&openai, &home).await;

    let listed = host
        .request("invoke", json!({"name": "models"}))
        .await
        .unwrap();

    assert_eq!(
        listed,
        json!({"values": [
            {"value": "gpt-a", "label": "GPT A",
                "description": "For everyday work; context 500k, up to 872k; effort low, max; \
                                service_tier priority (2x speed)"},
            {"value": "gpt-b", "label": "GPT B"},
        ]})
    );
}

#[tokio::test]
async fn the_window_of_a_model_is_the_one_chatgpt_says() {
    let openai = OpenAi::start().await;
    let home = tempfile::tempdir().unwrap();
    let mut host = signed_in(&openai, &home).await;

    for (model, window) in [
        ("gpt-a", json!(500_000)),
        ("gpt-hidden", json!(1000)),
        ("gpt-b", Value::Null),
        ("gpt-new", Value::Null),
    ] {
        let completed = host.complete(said(model, "hello")).await.unwrap();

        assert_eq!(completed["context_window"], window, "{model}");
    }

    let sent = openai.server.sent();
    let asked = sent.iter().filter(|sent| sent.path == "/v1/models");

    assert_eq!(asked.count(), 1);
}

#[tokio::test]
async fn it_offers_what_the_plans_take_alone() {
    let openai = OpenAi::start().await;
    let home = tempfile::tempdir().unwrap();
    let mut host = signed_in(&openai, &home).await;
    let mut request = said(MODEL, "hello");

    request["options"] = json!({"reasoning_context": "current_turn",
        "reasoning_summary": "auto", "verbosity": "low", "service_tier": "priority",
        "web_search": true});

    host.complete(request.clone()).await.unwrap();

    let sent = openai.asked().pop().unwrap().body;

    assert_eq!(
        sent["reasoning"],
        json!({"context": "current_turn", "summary": "auto"})
    );
    assert_eq!(sent["tools"][0]["type"], "web_search");
    assert_eq!(sent["text"], json!({"verbosity": "low"}));
    assert_eq!(sent["service_tier"], "priority");

    // The API has it, and the plans do not.
    request["options"] = json!({"temperature": 1});

    let (_, refused) = host.complete(request).await.unwrap_err();

    assert_eq!(
        refused,
        "invalid options: there is no option \"temperature\""
    );

    let efforts = host
        .request("invoke", json!({"name": "efforts"}))
        .await
        .unwrap();

    assert_eq!(efforts["values"][0]["value"], "low");
}

#[tokio::test]
async fn signing_out_takes_the_sign_in_back() {
    let openai = OpenAi::start().await;
    let home = tempfile::tempdir().unwrap();
    let mut host = signed_in(&openai, &home).await;
    let kept = grant(&home).unwrap();
    let known = store(&home).registration(RESOURCE).unwrap();

    assert_eq!(
        host.invoke("logout").await.unwrap(),
        "rumbo is signed out of ChatGPT"
    );
    assert_eq!(openai.state().revoked, [kept.refresh_token]);
    assert!(grant(&home).is_none());

    // It is still the same installation.
    assert_ne!(known, Registration::default());
    assert_eq!(store(&home).registration(RESOURCE).unwrap(), known);

    let account = host.invoke("account").await.unwrap();

    assert!(account.starts_with("not signed in"), "{account}");
    assert_eq!(
        host.invoke("logout").await.unwrap(),
        "rumbo is not signed in to ChatGPT"
    );

    // What is not taken back is gone here, and said.
    host.invoke("login").await.unwrap();
    openai.state().keeps = true;

    let text = host.invoke("logout").await.unwrap();

    assert!(text.contains("did not confirm"), "{text}");
    assert!(grant(&home).is_none());
}
