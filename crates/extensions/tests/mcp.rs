//! The extension protocol on one side and a local MCP server on the other.

#[path = "../../providers/tests/support/server.rs"]
#[allow(dead_code)]
mod server;

use std::sync::Arc;
use std::time::Duration;

use rumbo_extensions::{Place, extend};
use serde_json::{Value, json};
use server::{Reply, Sent, Server, answer};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::task::JoinHandle;
use url::Url;

struct Host {
    pipe: BufReader<DuplexStream>,
    running: JoinHandle<Result<(), rumbo_serve::Failure>>,
}

async fn soon<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .unwrap()
}

impl Host {
    fn new(home: &TempDir, command: Vec<String>) -> Self {
        let place = Place {
            credentials: home.path().join("credentials"),
            browser: Arc::new(|_| Ok(())),
            environment: Arc::new(|name| (name == "BOOKS").then(|| "fixed".to_string())),
            diagnostics: Arc::new(|_| {}),
        };
        let (host, extension) = tokio::io::duplex(8192);
        let (reader, writer) = tokio::io::split(extension);
        let running = tokio::spawn(extend(place, command, reader, writer));
        Self {
            pipe: BufReader::new(host),
            running,
        }
    }

    async fn send(&mut self, message: Value) {
        self.pipe
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn next(&mut self) -> Value {
        let mut line = String::new();
        soon(self.pipe.read_line(&mut line)).await.unwrap();
        serde_json::from_str(&line).unwrap()
    }

    async fn ask(&mut self, method: &str, params: Value) -> Value {
        self.send(json!({"id":9,"method":method,"params":params}))
            .await;
        self.next().await
    }

    async fn initialize(&mut self, config: Value) -> Value {
        self.ask("initialize", json!({"name":"books","config":config}))
            .await
    }

    async fn close(mut self) {
        assert_eq!(self.ask("shutdown", json!({})).await["result"], json!({}));
        soon(self.running).await.unwrap().unwrap();
    }
}

fn serve(sent: &Sent) -> Reply {
    let id = &sent.body["id"];
    let result = match sent.body["method"].as_str() {
        Some("initialize") => {
            let hello = json!({"protocolVersion": "2025-06-18", "serverInfo": {"name":"books"}});

            return Reply::Headers(
                200,
                "Mcp-Session-Id: books\r\n".into(),
                json!({"id": id, "result": hello}).to_string(),
            );
        }
        Some("tools/list") if sent.body["params"]["cursor"].is_null() => {
            json!({"tools":[{"name":"put"}],"nextCursor":"next"})
        }
        Some("tools/list") => json!({"tools":[{"name":"find","title":"Find a book"}]}),
        Some("tools/call") => {
            let data = json!({
                "content": [
                    {"type":"text","text":"found"},
                    {"type":"resource","resource":{"text":"one"}},
                    {"type":"image","mimeType":"image/png","data":"YQ=="}
                ],
                "isError": true,
            });

            return Reply::Headers(
                200,
                "Content-Type: text/event-stream\r\n".into(),
                format!(
                    "data: {{\"method\":\"progress\"}}\n\ndata: {{\"id\":{id},\ndata: \"result\":{data}}}\n\n"
                ),
            );
        }
        _ => return answer(202, json!({})),
    };

    answer(200, json!({"id":id,"result":result}))
}

#[tokio::test]
async fn http_negotiates_a_session_lists_all_pages_and_calls_only_selected_tools() {
    let home = tempfile::tempdir().unwrap();
    let server = Server::start(serve).await;
    let mut host = Host::new(&home, vec![]);
    let hello = host
        .initialize(
            json!({"url":server.address,"prefix":"book_","tools":" find, ","token_env":"BOOKS"}),
        )
        .await;
    assert_eq!(
        hello["result"]["tools"],
        json!([{"name":"book_find","description":"Find a book","schema":{"type":"object"}}])
    );
    let listed = host.ask("invoke", json!({"name":"tools"})).await;
    assert_eq!(listed["result"]["values"][1]["label"], "chosen");
    assert!(
        host.ask("call", json!({"name":"book_put"}))
            .await
            .get("error")
            .is_some()
    );
    let result = host
        .ask("call", json!({"name":"book_find","args":{"title":"A"}}))
        .await;
    assert_eq!(
        result["result"],
        json!({"text":"found\none","images":[{"media_type":"image/png","data":"YQ=="}],"is_error":true})
    );
    host.close().await;

    let sent = server.sent();
    assert_eq!(sent.len(), 6);
    assert!(sent.iter().all(|s| s.key() == Some("Bearer fixed")));
    for request in &sent[1..] {
        assert_eq!(request.headers["mcp-session-id"], "books");
        assert_eq!(request.headers["mcp-protocol-version"], "2025-06-18");
    }
    assert_eq!(sent[3].body["params"]["cursor"], "next");
    assert_eq!(
        sent[4].body["params"],
        json!({"name":"find","arguments":{"title":"A"}})
    );
    assert_eq!(sent[5].method, "DELETE");
}

#[tokio::test]
async fn a_bad_configuration_can_be_corrected_before_starting() {
    let home = tempfile::tempdir().unwrap();
    let server = Server::start(serve).await;
    let mut host = Host::new(&home, vec![]);
    assert!(host.ask("call", json!({})).await.get("error").is_some());
    for config in [
        json!({}),
        json!({"unknown":"x"}),
        json!({"url":server.address,"token_env":"missing"}),
        json!({"url":server.address,"token_env":"BOOKS","client_id":"a"}),
        json!({"url":server.address,"tools":"unknown"}),
    ] {
        assert!(host.initialize(config).await.get("error").is_some());
    }
    assert!(
        host.initialize(json!({"url":server.address}))
            .await
            .get("result")
            .is_some()
    );
    assert_eq!(
        host.ask("unknown", json!({})).await["error"]["code"],
        -32601
    );
    host.close().await;
}

#[tokio::test]
async fn cancellation_tells_the_server_which_call_to_stop() {
    let home = tempfile::tempdir().unwrap();
    let server = Server::start(|sent| {
        if sent.body["method"] == "tools/call" {
            Reply::Never
        } else {
            serve(sent)
        }
    })
    .await;
    let mut host = Host::new(&home, vec![]);
    host.initialize(json!({"url":server.address})).await;
    host.send(json!({"id":20,"method":"call","params":{"name":"find"}}))
        .await;
    soon(async {
        while server.sent().len() < 5 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    host.send(json!({"method":"cancel","params":{"id":20}}))
        .await;
    assert!(host.next().await.get("error").is_some());
    soon(async {
        while server.sent().len() < 6 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    let sent = server.sent();
    assert_eq!(sent[5].body["method"], "notifications/cancelled");
    assert_eq!(sent[5].body["params"]["requestId"], sent[4].body["id"]);
    host.close().await;
}

#[tokio::test]
async fn login_renewal_and_logout_change_what_the_host_can_ask_for() {
    let home = tempfile::tempdir().unwrap();
    let server = Server::start(|sent| {
        let base = format!("http://{}", sent.headers["host"]);
        match sent.path.as_str() {
            "/.well-known/oauth-protected-resource/books" => answer(
                200,
                json!({"authorization_servers":[base],"scopes_supported":["books"]}),
            ),
            "/.well-known/oauth-authorization-server" => answer(
                200,
                json!({
                    "authorization_endpoint":format!("{base}/login"),
                    "token_endpoint":format!("{base}/token"),
                    "registration_endpoint":format!("{base}/register"),
                }),
            ),
            "/register" => answer(201, json!({"client_id":"rumbo"})),
            "/token" if sent.written.contains("grant_type=refresh_token") => {
                answer(200, json!({"access_token":"second"}))
            }
            "/token" => answer(200, json!({"access_token":"first","refresh_token":"renew"})),
            "/books" if sent.key() == Some("Bearer second") => serve(sent),
            _ => answer(401, json!({})),
        }
    })
    .await;
    let config = json!({"url":format!("{}/books",server.address)});
    let mut host = Host::new(&home, vec![]);
    let hello = host.initialize(config.clone()).await;
    assert_eq!(hello["result"]["functions"][0]["name"], "login");
    let invitation = host.ask("invoke", json!({"name":"login"})).await;
    let url = Url::parse(
        invitation["params"]["text"]
            .as_str()
            .unwrap()
            .lines()
            .last()
            .unwrap(),
    )
    .unwrap();
    let fields: std::collections::HashMap<_, _> = url.query_pairs().collect();
    assert_eq!(fields["scope"], "books");
    assert_eq!(fields["code_challenge_method"], "S256");
    let question = host.next().await;
    assert_eq!(question["params"]["secret"], true);
    let callback = format!(
        "{}?state={}&code=ok",
        fields["redirect_uri"], fields["state"]
    );
    host.send(json!({"id":question["id"],"result":{"text":callback}}))
        .await;
    assert_eq!(host.next().await["method"], "changed");
    assert!(host.next().await.get("result").is_some());
    host.close().await;

    let mut host = Host::new(&home, vec![]);
    let hello = host.initialize(config.clone()).await;
    assert_eq!(hello["result"]["functions"][1]["name"], "logout");
    assert_eq!(
        server.sent().iter().filter(|s| s.path == "/token").count(),
        2
    );
    assert_eq!(
        host.ask("invoke", json!({"name":"logout"})).await["method"],
        "changed"
    );
    assert!(host.next().await.get("result").is_some());
    host.close().await;

    let mut host = Host::new(&home, vec![]);
    assert_eq!(
        host.initialize(config).await["result"]["functions"][0]["name"],
        "login"
    );
    host.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_command_can_ping_and_its_exit_ends_the_extension() {
    let home = tempfile::tempdir().unwrap();
    let script = r#"
        read -r init
        echo '{"id":"ready","method":"ping"}'
        read -r ping
        case "$ping" in *'"ready"'*'"result":{}'*) ;; *) exit 1 ;; esac
        echo '{"id":1,"result":{"serverInfo":{"name":"books"}}}'
        read -r initialized
        read -r list
        echo '{"id":2,"result":{"tools":[{"name":"find"}]}}'
        read -r call
        echo '{"id":3,"result":{"structuredContent":{"books":2}}}'
        read -r leave
    "#;
    let mut host = Host::new(&home, vec!["sh".into(), "-c".into(), script.into()]);
    assert!(host.initialize(json!({})).await.get("result").is_some());
    let found = host.ask("call", json!({"name":"find"})).await;
    assert_eq!(found["result"]["text"], r#"{"books":2}"#);
    host.send(json!({"id":10,"method":"call","params":{"name":"find"}}))
        .await;
    assert!(host.next().await.get("error").is_some());
    assert!(soon(host.running).await.unwrap().is_err());
}

#[tokio::test]
async fn a_refused_fixed_token_is_not_an_invitation_to_sign_in() {
    let home = tempfile::tempdir().unwrap();
    let server = Server::start(|_| answer(401, json!({}))).await;
    let mut host = Host::new(&home, vec![]);
    let refused = host
        .initialize(json!({"url":server.address,"token_env":"BOOKS"}))
        .await;
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(message.contains("token_env") && !message.contains("fixed"));
    assert_eq!(server.sent().len(), 1);
    host.close().await;
}

#[tokio::test]
async fn login_requires_secure_endpoints_and_pkce() {
    for (endpoint, methods, reason) in [
        ("http://example.org/token", json!(["S256"]), "HTTPS"),
        ("https://example.org/token", json!(["plain"]), "S256"),
    ] {
        let home = tempfile::tempdir().unwrap();
        let server = Server::start(move |sent| match sent.path.as_str() {
            "/.well-known/oauth-authorization-server" => answer(
                200,
                json!({
                    "authorization_endpoint":"https://example.org/login",
                    "token_endpoint":endpoint,
                    "code_challenge_methods_supported":methods,
                }),
            ),
            _ => answer(401, json!({})),
        })
        .await;
        let mut host = Host::new(&home, vec![]);
        host.initialize(json!({"url":server.address})).await;
        let refused = host.ask("invoke", json!({"name":"login"})).await;
        assert!(
            refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains(reason)
        );
        host.close().await;
    }
}
