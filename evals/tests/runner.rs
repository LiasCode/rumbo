//! The runner uses a separate configuration and history for each attempt.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use serde_json::Value;

#[test]
fn runs_keep_the_selected_provider_but_not_ambient_context() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let binary = root.join("agent");
    let report = root.join("report.jsonl");
    let config = "providers:\n  local:\n    command: [toy]\n  other:\n    command: [unused]\n";
    fs::write(root.join("config.yaml"), config).unwrap();
    fs::write(
        &binary,
        r#"#!/bin/sh
set -eu
[ "$RUMBO_CONFIG" != "$RUMBO_HOME/config.yaml" ]
grep -q toy "$RUMBO_CONFIG"
if grep -q unused "$RUMBO_CONFIG"; then exit 1; fi
[ "$RUMBO_AMBIENT_DIR" != "$RUMBO_HOME" ]
[ ! -e "$RUMBO_DATA" ]
folder="$RUMBO_DATA/sessions/12345678"
mkdir -p "$folder"
echo '{"dir":"/work","created_at":"2026-11-24T10:02:11Z"}' > "$folder/session.json"
echo '{"seq":1,"time":"2026-11-24T10:02:12Z","kind":"assistant","payload":{"message":{"role":"assistant","content":[]},"usage":{"input":5,"cache_write":2,"cache_read":4,"output":3}}}' > "$folder/entries.jsonl"
echo teal-amber
"#,
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_rumbo-evals"))
        .env("RUMBO_HOME", root)
        .env_remove("RUMBO_CONFIG")
        .env("TMPDIR", root)
        .args(["-task", "answer-only", "-model", "local/a/b", "-runs", "2"])
        .arg("-binary")
        .arg(binary)
        .arg("-out")
        .arg(&report)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(root.join("config.yaml")).unwrap(),
        config
    );
    assert!(!root.join("sessions").exists());

    let lines = fs::read_to_string(report).unwrap();
    assert_eq!(lines.lines().count(), 2);
    for (index, line) in lines.lines().enumerate() {
        let result: Value = serde_json::from_str(line).unwrap();
        assert_eq!(result["passed"], true);
        assert_eq!(result["run"], index + 1);
        assert_eq!(result["turns"], 1);
        assert_eq!(result["input_tokens"], 7);
        assert_eq!(result["cached_tokens"], 4);
        assert_eq!(result["output_tokens"], 3);
    }
}
