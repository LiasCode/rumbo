//! What waits on this machine for the browser to come back.

use rumbo_signin::Visit;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const PATH: &str = "/auth/callback";

/// Sends a request as it is written, and returns what is answered.
async fn send(host: &str, request: &str) -> String {
    let mut stream = TcpStream::connect(host).await.unwrap();
    let mut answer = String::new();

    stream.write_all(request.as_bytes()).await.unwrap();
    stream.read_to_string(&mut answer).await.unwrap();

    answer
}

#[tokio::test]
async fn only_the_browser_that_was_sent_comes_back() {
    let visit = Visit::start(PATH).await.unwrap();
    let state = visit.state.clone();

    let host = visit
        .redirect()
        .strip_prefix("http://")
        .unwrap()
        .strip_suffix(PATH)
        .unwrap()
        .to_string();

    let right = format!("GET {PATH}?code=c&state={state} HTTP/1.1\r\nHost: {host}\r\n\r\n");

    for (request, status) in [
        (right.replace("GET", "POST"), "404"),
        (right.replace(PATH, "/elsewhere"), "404"),
        // A page elsewhere, whose name was made to lead to this machine.
        (right.replace(&host, "example.com"), "404"),
        (right.replace(&state, "another"), "400"),
        (right.replace("code=c", &format!("state={state}")), "400"),
        (right.replace("state", "other"), "400"),
        ("nothing\r\n\r\n".to_string(), "404"),
        (right, "200"),
    ] {
        let answer = send(&host, &request).await;

        assert!(
            answer.starts_with(&format!("HTTP/1.1 {status} ")),
            "{request}{answer}"
        );
        assert!(answer.contains("Cache-Control: no-store"), "{answer}");
        assert!(!answer.contains(&state), "{answer}");
    }

    // Nothing waits any more once the sign-in ended.
    drop(visit);
    tokio::task::yield_now().await;

    assert!(TcpStream::connect(&host).await.is_err());
}

#[tokio::test]
async fn one_that_says_nothing_keeps_nobody_waiting() {
    let visit = Visit::start(PATH).await.unwrap();

    let host = visit
        .redirect()
        .trim_start_matches("http://")
        .trim_end_matches(PATH);

    let _silent = TcpStream::connect(host).await.unwrap();

    let request = format!(
        "GET {PATH}?state={} HTTP/1.1\r\nHost: {host}\r\n\r\n",
        visit.state
    );

    assert!(send(host, &request).await.starts_with("HTTP/1.1 200 "));
}

// The example of RFC 7636, in its appendix B.
#[tokio::test]
async fn the_challenge_is_the_one_of_the_verifier() {
    let mut visit = Visit::start(PATH).await.unwrap();

    assert_eq!(visit.verifier.len(), 43);

    visit.verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".to_string();

    assert_eq!(
        visit.challenge(),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
}
