use std::fs;

use rumbo_credentials::Store;

const OPENAI: &str = "https://api.openai.com/v1";
const LOCAL: &str = "http://localhost:11434/v1";

#[test]
fn keys_are_kept_by_server_and_only_for_the_user() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("rumbo").join("credentials");
    let store = Store::new(&dir, "openai");

    assert_eq!(store.api_key(OPENAI).unwrap(), None);

    store.set_api_key(OPENAI, "one").unwrap();
    store.set_api_key(LOCAL, "two").unwrap();

    assert_eq!(store.api_key(OPENAI).unwrap().as_deref(), Some("one"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mode = |path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

        assert_eq!(mode(store.path()), 0o600);
        assert_eq!(mode(&dir), 0o700);
    }

    // Removing the key of one server leaves the other's.
    assert!(store.remove_api_key(OPENAI).unwrap());
    assert!(!store.remove_api_key(OPENAI).unwrap());
    assert_eq!(store.api_key(OPENAI).unwrap(), None);
    assert_eq!(store.api_key(LOCAL).unwrap().as_deref(), Some("two"));

    let mut left: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();

    left.sort();

    assert_eq!(left, ["openai.json", "openai.json.lock"]);
}

// The file is the one the rumbo written in Go keeps, which has more in it
// than this one reads.
#[test]
fn what_else_is_kept_for_a_server_stays() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path(), "openai");

    let written = r#"{
  "https://api.openai.com/v1": {
    "api_key": "one",
    "client_id": "app",
    "grant": {
      "subject": "user",
      "scopes": [
        "a"
      ]
    }
  }
}
"#;

    fs::write(store.path(), written).unwrap();
    store.set_api_key(OPENAI, "two").unwrap();

    assert_eq!(
        fs::read_to_string(store.path()).unwrap(),
        written.replace("one", "two")
    );
}

#[test]
fn a_broken_file_is_said_and_its_contents_are_not() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path(), "anthropic");

    fs::write(store.path(), r#"{"https://example": "sk-secret"}"#).unwrap();

    let said = store.api_key("https://example").unwrap_err().to_string();

    assert!(said.contains("cannot be read"), "{said}");
    assert!(!said.contains("sk-secret"), "{said}");
    assert!(store.set_api_key("https://example", "key").is_err());
}
