//! A front end the host starts, as the host sees it. The front ends here
//! are the system's shell, which has file descriptors to be given the
//! protocol on only on Unix.
#![cfg(unix)]

use std::time::Duration;

use rumbo_frontend::start;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Waits for what the test expects to happen, and fails when it does not.
async fn soon<T>(expected: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), expected)
        .await
        .expect("it did not happen")
}

fn shell(script: &str) -> Vec<String> {
    ["sh", "-c", script].map(String::from).to_vec()
}

#[tokio::test]
async fn a_front_end_the_host_starts_is_given_its_ends_of_the_protocol() {
    let script = "IFS= read -r line <&3; printf 'heard %s\\n' \"$line\" >&4; exit 7";
    let (process, mut ends) = start(&shell(script)).unwrap();

    ends.writer.write_all(b"hello\n").await.unwrap();
    ends.writer.flush().await.unwrap();

    let mut lines = BufReader::new(ends.reader).lines();

    assert_eq!(
        soon(lines.next_line()).await.unwrap().as_deref(),
        Some("heard hello")
    );

    // A front end that is gone is the end of the connection, and its exit
    // code is the host's to pass on.
    assert_eq!(soon(lines.next_line()).await.unwrap(), None);
    assert_eq!(soon(process.wait()).await, 7);
}

#[tokio::test]
async fn a_front_end_that_does_not_answer_is_stopped() {
    // Without `exec`, a shell like dash runs `sleep` as a child, which
    // outlives the shell and holds the connection open.
    let (process, ends) = start(&shell("exec sleep 30")).unwrap();

    soon(process.kill()).await;

    let mut lines = BufReader::new(ends.reader).lines();

    assert_eq!(soon(lines.next_line()).await.unwrap(), None);
}

#[tokio::test]
async fn a_front_end_that_is_not_there_does_not_start() {
    assert!(start(&["rumbo-no-such-front-end".to_string()]).is_err());
    assert!(start(&[]).is_err());
}
