use std::fs;

use rumbo_credentials::{Grant, Registration, Store};

const OPENAI: &str = "https://api.openai.com/v1";
const LOCAL: &str = "http://localhost:11434/v1";

#[test]
fn keys_are_kept_by_server_and_only_for_the_user() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("rumbo").join("credentials");
    let store = Store::new(&dir, "openai");

    assert_eq!(store.api_key(OPENAI).unwrap(), None);

    store.hold().unwrap().set_api_key(OPENAI, "one").unwrap();
    store.hold().unwrap().set_api_key(LOCAL, "two").unwrap();

    assert_eq!(store.api_key(OPENAI).unwrap().as_deref(), Some("one"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mode = |path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

        assert_eq!(mode(store.path()), 0o600);
        assert_eq!(mode(&dir), 0o700);
    }

    // Removing the key of one server leaves the other's.
    assert!(store.hold().unwrap().remove_api_key(OPENAI).unwrap());
    assert!(!store.hold().unwrap().remove_api_key(OPENAI).unwrap());
    assert_eq!(store.api_key(OPENAI).unwrap(), None);
    assert_eq!(store.api_key(LOCAL).unwrap().as_deref(), Some("two"));

    let mut left: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();

    left.sort();

    assert_eq!(left, ["openai.json", "openai.json.lock"]);
}

// The file is the one the rumbo written in Go keeps, and may have more in
// it than this one reads.
#[test]
fn what_else_is_kept_for_a_server_stays() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path(), "openai");

    let written = r#"{
  "https://api.openai.com/v1": {
    "api_key": "one",
    "client_id": "app",
    "host_id": "urn:uuid:1",
    "grant": {
      "subject": "user",
      "email": "person@example.com",
      "access_token": "access",
      "refresh_token": "refresh",
      "expires_at": "2026-12-16T21:25:03.123456789Z",
      "refresh_after": "2026-12-16T21:20:00Z",
      "scopes": [
        "openid",
        "email"
      ],
      "id_token": "proof"
    },
    "later": {
      "more": 1
    }
  }
}
"#;

    fs::write(store.path(), written).unwrap();
    store.hold().unwrap().set_api_key(OPENAI, "two").unwrap();

    assert_eq!(
        fs::read_to_string(store.path()).unwrap(),
        written.replace("one", "two")
    );
}

#[test]
fn what_signing_in_gave_goes_and_the_registration_stays() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path(), "chatgpt");

    assert!(store.grant(OPENAI).unwrap().is_none());
    assert_eq!(store.registration(OPENAI).unwrap(), Registration::default());

    let known = Registration {
        client_id: "app".to_string(),
        host_id: "urn:uuid:1".to_string(),
    };

    // As the rumbo written in Go writes one with the least in it.
    let grant = r#"{"subject": "", "access_token": "access", "refresh_token": "",
        "expires_at": "0001-01-01T00:00:00Z", "scopes": null}"#;

    let grant: Grant = serde_json::from_str(grant).unwrap();

    assert!(grant.expires_at.is_none() && grant.scopes.is_empty());

    let held = store.hold().unwrap();

    held.set_registration(OPENAI, &known).unwrap();
    held.set_grant(OPENAI, Some(grant)).unwrap();

    assert_eq!(store.grant(OPENAI).unwrap().unwrap().access_token, "access");

    // Nobody else can change it meanwhile, in this process or in another.
    assert!(store.try_hold().unwrap().is_none());

    held.set_grant(OPENAI, None).unwrap();
    drop(held);

    assert!(store.try_hold().unwrap().is_some());
    assert!(store.grant(OPENAI).unwrap().is_none());
    assert_eq!(store.registration(OPENAI).unwrap(), known);
}

#[test]
fn a_broken_file_is_said_and_its_contents_are_not() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path(), "anthropic");

    fs::write(store.path(), r#"{"https://example": "sk-secret"}"#).unwrap();

    let said = store.api_key("https://example").unwrap_err().to_string();

    assert!(said.contains("cannot be read"), "{said}");
    assert!(!said.contains("sk-secret"), "{said}");
    assert!(
        store
            .hold()
            .unwrap()
            .set_api_key("https://example", "key")
            .is_err()
    );
}
