//! The rumbo program, as whoever starts it sees it. Every test gives it a
//! directory of its own to keep its files in, so none reads what the user
//! chose.

use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// The directory rumbo keeps its files in, and one to work in.
struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    /// A home whose configuration file holds `config`. The words `HOME`
    /// in it stand for the directory.
    fn new(config: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();

        std::fs::create_dir(dir.path().join("work")).unwrap();

        let home = Self { dir };

        std::fs::write(home.path().join("config.yaml"), home.placed(config)).unwrap();

        home
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn work(&self) -> PathBuf {
        self.path().join("work").canonicalize().unwrap()
    }

    /// `text` with the directory where it says `HOME`, written as YAML
    /// and JSON both take it between double quotes.
    fn placed(&self, text: &str) -> String {
        let here = self.path().display().to_string().replace('\\', "\\\\");

        text.replace("HOME", &here)
    }

    /// rumbo, started in the directory to work in.
    fn rumbo(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rumbo"));

        command
            .args(args)
            .current_dir(self.work())
            .env("RUMBO_HOME", self.path())
            .env_remove("RUMBO_CONFIG")
            .env_remove("RUMBO_DATA")
            .env_remove("RUMBO_AMBIENT_DIR")
            .stdin(Stdio::null());

        command
    }

    /// What rumbo says when it is run to its end.
    async fn said(&self, args: &[&str]) -> (Option<i32>, String, String) {
        let Output {
            status,
            stdout,
            stderr,
        } = soon(self.rumbo(args).output()).await.unwrap();

        (
            status.code(),
            String::from_utf8(stdout).unwrap(),
            String::from_utf8(stderr).unwrap(),
        )
    }

    /// The requests the provider `name` was sent, in order.
    fn requests(&self, name: &str) -> Vec<Value> {
        std::fs::read_to_string(self.path().join(format!("{name}.requests")))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

/// Waits for what the test expects to happen, and fails when it does not.
async fn soon<T>(expected: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), expected)
        .await
        .expect("it did not happen")
}

/// The command of a provider that answers each request it reads with the
/// next of the replies in the file `<name>.replies` of `dir`, whatever the
/// request is, and keeps what it was sent in `<name>.requests`. It is the
/// system's shell, so it is there on every system. The command is written
/// as a list, as the configuration file and a manifest take it.
fn canned(dir: &str, name: &str) -> String {
    let replies = format!("{dir}/{name}.replies");
    let requests = format!("{dir}/{name}.requests");

    let command: Vec<String> = if cfg!(windows) {
        let script = format!(
            "foreach ($reply in [IO.File]::ReadAllLines('{replies}')) {{ \
                 $request = [Console]::In.ReadLine(); \
                 if ($null -eq $request) {{ exit }}; \
                 [IO.File]::AppendAllText('{requests}', $request + [Environment]::NewLine); \
                 [Console]::Out.WriteLine($reply) \
             }}"
        );

        [
            "powershell.exe",
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &script,
        ]
        .map(String::from)
        .to_vec()
    } else {
        let script = "while IFS= read -r reply <&3; do \
                          IFS= read -r request || exit 0; \
                          printf '%s\\n' \"$request\" >> \"$2\"; \
                          printf '%s\\n' \"$reply\"; \
                      done 3< \"$1\"";

        ["sh", "-c", script, "sh", &replies, &requests]
            .map(String::from)
            .to_vec()
    };

    serde_json::to_string(&command).unwrap()
}

/// Writes what the provider `name` answers, in order: to being started,
/// and then to each request for a message.
fn replies(dir: &Path, name: &str, answers: &[&str]) {
    let mut lines = vec![
        json!({"jsonrpc": "2.0", "id": 1, "result": {
            "protocol": 1,
            "name": name,
            "options": [{"name": "effort", "type": "string", "enum": ["low", "high"]}],
        }})
        .to_string(),
    ];

    for (index, text) in answers.iter().enumerate() {
        lines.push(
            json!({"jsonrpc": "2.0", "id": index + 2, "result": {
                "message": {"role": "assistant", "content": [{"type": "text", "text": text}]},
                "stop": "end",
                "usage": {"input": 7, "output": 1},
            }})
            .to_string(),
        );
    }

    std::fs::write(dir.join(format!("{name}.replies")), lines.join("\n") + "\n").unwrap();
}

/// A front end by hand that started `rumbo serve`.
struct FrontEnd {
    host: Child,
    writer: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    /// What the host said when the connection opened.
    hello: Value,
}

impl FrontEnd {
    async fn start(home: &Home, args: &[&str]) -> Self {
        let mut host = home
            .rumbo(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();

        let mut front = Self {
            writer: host.stdin.take().unwrap(),
            lines: BufReader::new(host.stdout.take().unwrap()).lines(),
            host,
            hello: Value::Null,
        };

        let hello = front.next().await.expect("the host said nothing");

        front
            .send(json!({"id": hello["id"], "result": {"protocol": 3, "name": "test"}}))
            .await;

        front.hello = hello["params"].clone();

        front
    }

    async fn send(&mut self, message: Value) {
        self.writer
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn next(&mut self) -> Option<Value> {
        let line = soon(self.lines.next_line()).await.unwrap()?;

        Some(serde_json::from_str(&line).unwrap())
    }

    /// Sends a request and returns its answer, with the events told
    /// before it.
    async fn ask(&mut self, id: i64, method: &str, params: Value) -> (Value, Vec<Value>) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;

        let mut events = Vec::new();

        loop {
            let message = self.next().await.expect("the host closed the connection");

            if message["id"] == id {
                return (message, events);
            }

            if message["method"] == "event" {
                events.push(message["params"].clone());
            }
        }
    }

    /// Calls a function of the host, and returns its answer or its error.
    async fn call(&mut self, name: &str, params: Value) -> Result<Value, String> {
        let (answer, _) = self
            .ask(
                100,
                "invoke",
                json!({"target": "host", "name": name, "params": params}),
            )
            .await;

        match answer["error"]["message"].as_str() {
            Some(why) => Err(why.to_string()),
            None => Ok(answer["result"].clone()),
        }
    }

    /// Closes the connection, and returns the exit code of the host.
    async fn close(mut self) -> Option<i32> {
        drop(self.writer);

        soon(self.host.wait()).await.unwrap().code()
    }
}

/// A configuration with the provider `canned`, which a new session uses.
fn with_canned(home: &str) -> String {
    format!(
        "system:\n  default_provider: canned\n  max_tokens: 900\n  max_turns: 30\n  \
         computer: on\n  compact_at: 50%\n\
         providers:\n  canned:\n    command: {}\n    model: small\n    \
         config:\n      effort: low\n      base_url: http://localhost\n      cache: on\n",
        canned(home, "canned")
    )
}

#[tokio::test]
async fn serve_is_the_host_of_the_front_end_that_started_it() {
    let home = Home::new(&format!(
        "{}  local:\n    command: [/bin/local, --fast]\n  broken:\n    model: none\n",
        with_canned("HOME")
    ));

    replies(home.path(), "canned", &["Hello.", "Again."]);

    let mut front = FrontEnd::start(&home, &["serve", "say hi"]).await;

    assert_eq!(front.hello["provider"], "canned");
    assert_eq!(front.hello["model"], "small");
    assert_eq!(front.hello["objective"], "say hi");
    assert_eq!(front.hello["dir"], home.work().display().to_string());

    let (answer, events) = front.ask(1, "run", json!({"objective": "say hi"})).await;
    let id = answer["result"]["session"].as_str().unwrap().to_string();

    assert_eq!(answer["result"]["status"], "done");
    assert_eq!(events[0]["type"], "context");
    assert_eq!(events[1]["text"], "Hello.");
    assert_eq!(events[2]["type"], "turn");
    assert_eq!(front.close().await, Some(0));

    // The provider is started with its configuration, and each request
    // takes the model set for it, the options of its configuration, and
    // the limit of the system.
    let requests = home.requests("canned");

    assert_eq!(
        requests[0]["params"]["config"],
        json!({"effort": "low", "base_url": "http://localhost", "cache": "on"})
    );

    assert_eq!(requests[1]["method"], "complete");
    assert_eq!(requests[1]["params"]["model"], "small");
    assert_eq!(requests[1]["params"]["options"], json!({"effort": "low"}));
    assert_eq!(requests[1]["params"]["max_tokens"], 900);

    // The session is continued by its id, or as the latest of the
    // directory, and keeps what the command line chooses for it.
    std::fs::remove_file(home.path().join("canned.requests")).unwrap();

    let mut front =
        FrontEnd::start(&home, &["serve", "-c", "-m", "big", "-o", "effort=high"]).await;

    assert_eq!(front.hello["session"], id.as_str());
    assert_eq!(front.hello["title"], "say hi");
    assert_eq!(front.hello["model"], "big");

    let (answer, _) = front.ask(1, "run", json!({"objective": "again"})).await;

    assert_eq!(
        answer["result"],
        json!({"status": "done", "session": id.as_str()})
    );
    assert_eq!(front.close().await, Some(0));

    // The provider was started once to check the option, and once to work.
    let asked: Vec<Value> = home
        .requests("canned")
        .into_iter()
        .filter(|request| request["method"] == "complete")
        .collect();

    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["params"]["model"], "big");
    assert_eq!(asked[0]["params"]["options"], json!({"effort": "high"}));
    assert_eq!(asked[0]["params"]["messages"].as_array().unwrap().len(), 3);

    let mut front = FrontEnd::start(&home, &["serve", "-c"]).await;

    assert_eq!(front.hello["model"], "big");

    // A front end is told the providers there are, also one that cannot be
    // started, and changes to another.
    let (listed, _) = front
        .ask(1, "invoke", json!({"target": "host", "name": "providers"}))
        .await;

    let command: Vec<String> =
        serde_json::from_str(&canned(&home.path().display().to_string(), "canned")).unwrap();

    assert_eq!(
        listed["result"]["values"],
        json!([
            {"value": "broken", "description": format!(
                "the provider \"broken\" has no command in {}",
                home.path().join("config.yaml").display()
            )},
            {"value": "canned", "description": command.join(" ")},
            {"value": "local", "description": "/bin/local --fast"},
        ])
    );

    let (used, _) = front
        .ask(
            2,
            "invoke",
            json!({"target": "host", "name": "use", "params": {"provider": "local", "model": "tiny"}}),
        )
        .await;

    assert_eq!(used["result"]["state"]["provider"], "local");
    assert_eq!(front.close().await, Some(0));

    let front = FrontEnd::start(&home, &["serve", "-c"]).await;

    assert_eq!(
        (&front.hello["provider"], &front.hello["model"]),
        (&json!("local"), &json!("tiny"))
    );
    assert_eq!(front.close().await, Some(0));

    let (code, _, said) = home.said(&["serve", "-s", &id, "-r"]).await;

    // With nobody at the other end there is no front end to be the host
    // of.
    assert_eq!(
        (code, said.as_str()),
        (
            Some(1),
            "rumbo: the front end closed the connection before it answered initialize\n"
        )
    );
}

#[tokio::test]
async fn a_plugin_brings_a_provider_that_the_user_sets() {
    let home = Home::new(
        "system:\n  default_provider: canned\n\
         providers:\n  brought:\n    model: tiny\n    config:\n      effort: high\n\
         plugins:\n  team:\n    source: \"HOME/team\"\n",
    );

    let plugin = home.path().join("team");

    std::fs::create_dir(&plugin).unwrap();

    std::fs::write(
        plugin.join("plugin.yaml"),
        format!(
            "name: team\ndescription: What the team uses.\nbuild: [make]\n\
             providers:\n  brought:\n    command: {}\n    \
             config:\n      effort: low\n      region: eu\n",
            canned("{plugin}", "brought")
        ),
    )
    .unwrap();

    replies(&plugin, "brought", &["Hello."]);

    let mut front = FrontEnd::start(&home, &["serve", "-p", "brought"]).await;

    assert_eq!(front.hello["provider"], "brought");
    assert_eq!(front.hello["model"], "tiny");

    let (answer, _) = front.ask(1, "run", json!({"objective": "say hi"})).await;

    assert_eq!(answer["result"]["status"], "done");
    assert_eq!(front.close().await, Some(0));

    // What the user set goes over what the plugin gives, field by field.
    let requests: Vec<Value> = std::fs::read_to_string(plugin.join("brought.requests"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();

    assert_eq!(
        requests[0]["params"]["config"],
        json!({"effort": "high", "region": "eu"})
    );

    assert_eq!(requests[1]["params"]["options"], json!({"effort": "high"}));
}

#[tokio::test]
async fn what_a_person_changes_is_kept_in_their_file_as_they_wrote_it() {
    let command = canned("HOME", "canned");

    let home = Home::new(&format!(
        "# mine\nsystem:\n  default_provider: canned # at home\n  computer: on\n\n\
         providers:\n  canned:\n    command: {command}\n    # a small one\n    model: small\n\
         plugins:\n  team:\n    source: \"HOME/team\"\n"
    ));

    let plugin = home.path().join("team");
    let config = home.path().join("config.yaml");
    let written = || std::fs::read_to_string(&config).unwrap();
    let begun = written();

    std::fs::create_dir(&plugin).unwrap();
    std::fs::write(
        plugin.join("plugin.yaml"),
        "providers:\n  brought:\n    command: [/bin/brought]\n    config:\n      region: eu\n",
    )
    .unwrap();

    replies(home.path(), "canned", &["Hello."]);

    let mut front = FrontEnd::start(&home, &["serve"]).await;

    for (name, params) in [
        ("system-set", json!({"change": "max_tokens=700"})),
        ("system-set", json!({"change": "compact_at=70%"})),
        (
            "provider-set",
            json!({"provider": "canned", "change": "effort=high"}),
        ),
        (
            "provider-set",
            json!({"provider": "canned", "change": "model=big"}),
        ),
        (
            "provider-add",
            json!({"name": "second", "command": "/bin/none --fast"}),
        ),
    ] {
        let answer = front.call(name, params).await;

        match name {
            "provider-add" => assert!(
                answer
                    .unwrap_err()
                    .starts_with("the provider second was not registered: "),
            ),
            _ => drop(answer.unwrap()),
        }
    }

    // Only what was changed is different, and what did not work is not
    // there.
    let changed = begun
        .replace(
            "  computer: on\n",
            "  computer: on\n  max_tokens: 700\n  compact_at: \"70%\"\n",
        )
        .replace(
            "    model: small\n",
            "    model: big\n    config:\n      effort: high\n",
        );

    assert_eq!(written(), changed);

    // It applies to the next run of this very rumbo, but for the model,
    // which is the session's since it started.
    let (answer, _) = front.ask(1, "run", json!({"objective": "say hi"})).await;
    let requests = home.requests("canned");
    let sent = requests.last().unwrap();

    assert_eq!(answer["result"]["status"], "done");
    assert_eq!(sent["params"]["options"], json!({"effort": "high"}));
    assert_eq!(sent["params"]["max_tokens"], 700);
    assert_eq!(sent["params"]["model"], "small");

    let shown = front.call("config", json!({})).await.unwrap();
    let shown = shown["text"].as_str().unwrap();

    for line in [
        &["default_provider", "canned", "config.yaml"][..],
        &["max_turns", "(not set)", "no limit"],
        &["max_tokens", "700", "config.yaml"],
        &[
            "computer",
            "on",
            "config.yaml; this rumbo does not use it yet",
        ],
        &["brought", "/bin/brought, from the plugin team"],
        &["region", "eu", "plugin team"],
        &["effort", "high", "config.yaml"],
        &["plain", "built in"],
    ] {
        let words = line.join(" ");

        assert!(
            shown
                .lines()
                .any(|shown| { shown.split_whitespace().collect::<Vec<_>>().join(" ") == words }),
            "{words:?} is not in:\n{shown}"
        );
    }

    for (name, params, why) in [
        (
            "system-set",
            json!({"change": "max_turns=many"}),
            "the setting max_turns must be a whole number, zero or more, got \"many\"",
        ),
        (
            "system-set",
            json!({"change": "max_turns="}),
            "max_turns is not set in config.yaml, so there is nothing to give back",
        ),
        (
            "system-set",
            json!({"change": "compact_at=120%"}),
            "the setting compact_at must be a share of the model's context between 0% and 100%, \
             such as 80%, or 0% for never, got \"120%\"",
        ),
        (
            "system-set",
            json!({"change": "computer=off"}),
            "this rumbo does not use computer yet, so it does not change it; config.yaml can \
             hold it for one that does",
        ),
        (
            "provider-add",
            json!({"name": "canned", "command": "/bin/x"}),
            "the provider canned was not registered: config.yaml already has a provider canned; \
             remove it first, or use another name",
        ),
        (
            "provider-rm",
            json!({"provider": "brought"}),
            "the provider brought comes with the plugin team, with nothing of yours to remove",
        ),
    ] {
        assert_eq!(front.call(name, params).await, Err(why.to_string()));
    }

    assert_eq!(written(), changed);

    // What was chosen goes back to how it was, and a setting that names a
    // program lists those there are.
    let values = front.call("system-values", json!({})).await.unwrap();

    assert_eq!(
        values["values"][1],
        json!({"value": "default_provider=brought", "description":
               "provider a new session starts with, with the provider's model"})
    );

    for (name, params) in [
        ("system-set", json!({"change": "max_tokens="})),
        ("system-set", json!({"change": "compact_at="})),
        (
            "provider-set",
            json!({"provider": "canned", "change": "effort="}),
        ),
        (
            "provider-set",
            json!({"provider": "canned", "change": "model=small"}),
        ),
    ] {
        front.call(name, params).await.unwrap();
    }

    assert_eq!(written(), begun);

    front
        .call("use", json!({"provider": "brought", "model": "tiny"}))
        .await
        .unwrap();

    let removed = front
        .call("provider-rm", json!({"provider": "canned"}))
        .await
        .unwrap();

    assert_eq!(
        removed["text"],
        "removed the provider canned; a new session still starts with it, so choose another as \
         default_provider"
    );
    assert!(!written().contains("providers:"));
    assert_eq!(front.close().await, Some(0));
}

#[tokio::test]
async fn what_is_wrong_is_said_before_anything_starts() {
    let home = Home::new(&with_canned("HOME"));

    replies(home.path(), "canned", &[]);

    let refused = |said: (Option<i32>, String, String)| {
        assert_eq!(said.0, Some(1), "{}", said.2);
        assert_eq!(said.1, "");

        said.2
    };

    let config = home.path().join("config.yaml").display().to_string();
    let work = home.work().display().to_string();

    for (args, why) in [
        (
            vec!["serve", "-r", "go"],
            "rumbo: -r continues the unfinished run and takes no objective; use -c to give a new one\n".to_string(),
        ),
        (
            vec!["serve", "-c"],
            format!("rumbo: no session to continue in {work}\n"),
        ),
        (
            vec!["serve", "-s", "nope"],
            "rumbo: session nope not found\n".to_string(),
        ),
        (
            vec!["serve", "-p", "other"],
            format!(
                "rumbo: the provider \"other\" is not registered: {config} has no providers.other, \
                 and no plugin brings it\n"
            ),
        ),
        (
            vec!["serve", "-o", "effrot=high"],
            "rumbo: canned has no option \"effrot\"; it has: effort\n".to_string(),
        ),
        (
            vec!["serve", "-o", "effort=huge"],
            "rumbo: effort is one of: low, high; got \"huge\"\n".to_string(),
        ),
        (
            vec!["-f", "tui", "go"],
            format!(
                "rumbo: the front end \"tui\" is not registered: {config} has no frontends.tui, \
                 and no plugin brings it\n"
            ),
        ),
    ] {
        assert_eq!(refused(home.said(&args).await), why, "{args:?}");
    }

    // Nothing of it made a session.
    assert!(!home.path().join("sessions").exists());
}

#[tokio::test]
async fn a_configuration_that_cannot_be_what_was_meant_is_refused() {
    for (config, wrong) in [
        ("system:\n  default_provder: canned\n", "default_provder"),
        ("sistem:\n  default_provider: canned\n", "sistem"),
        ("providers:\n  local:\n    comand: [x]\n", "comand"),
        (
            "system:\n  max_turns: many\n  default_provider: local\nproviders:\n  local:\n    command: [x]\n",
            "max_turns",
        ),
        ("providers: [a, b]\n", "providers"),
    ] {
        let home = Home::new(config);
        let (code, _, said) = home.said(&["serve"]).await;

        assert_eq!(code, Some(1), "{config}");
        assert!(said.starts_with("rumbo: "), "{said}");
        assert!(said.contains(wrong), "{said}");
    }

    // No file at all, or one with nothing in it, chose nothing.
    let home = Home::new("# nothing yet\n");
    let config = home.path().join("config.yaml");
    let nothing = format!(
        "rumbo: no provider chosen: pass -p, or set system.default_provider in {}\n",
        config.display()
    );

    assert_eq!(home.said(&["serve"]).await.2, nothing);

    std::fs::remove_file(&config).unwrap();

    assert_eq!(home.said(&["serve"]).await.2, nothing);

    // A provider with no model cannot be given a task to start with.
    let home = Home::new("providers:\n  local:\n    command: [x]\n");

    assert_eq!(
        home.said(&["serve", "-p", "local", "go"]).await.2,
        format!(
            "rumbo: no model chosen for local: pass -m, or set providers.local.model in {}\n",
            home.path().join("config.yaml").display()
        )
    );
}

#[tokio::test]
async fn help_and_version_need_nothing() {
    let home = Home::new("not: [read");

    let (code, said, _) = home.said(&["version"]).await;

    assert_eq!(
        (code, said.as_str()),
        (Some(0), concat!("rumbo ", env!("CARGO_PKG_VERSION"), "\n"))
    );

    let (code, said, _) = home.said(&["help"]).await;

    assert_eq!(code, Some(0));
    assert!(said.starts_with("rumbo - a minimal agent harness\n"));

    let (code, _, said) = home.said(&["log"]).await;

    assert_eq!(code, Some(1));
    assert!(said.contains("rumbo log is not there yet"), "{said}");
}

/// rumbo starts a front end it is given the protocol on file descriptors,
/// which only Unix has; the front end here is its shell.
#[cfg(unix)]
#[tokio::test]
async fn rumbo_starts_the_front_end_chosen_and_ends_as_it_does() {
    // It keeps what it is told, says hello back, and ends with a code of
    // its own, which closes the connection.
    let script = "IFS= read -r hello <&3; \
                  printf '%s\\n' \"$hello\" > \"$1/hello.json\"; \
                  printf '%s\\n' \"$2\" > \"$1/self\"; \
                  printf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocol\":3,\"name\":\"sh\"}}' >&4; \
                  exit 5";

    let command = serde_json::to_string(&["sh", "-c", script, "sh", "HOME", "{self}"]).unwrap();

    let home = Home::new(&format!(
        "{}system:\n  default_provider: canned\n  frontend: shell\n\
         frontends:\n  shell:\n    command: {command}\n    config:\n      theme: plain\n",
        with_canned("HOME")
            .split_once("providers:")
            .map(|(_, providers)| format!("providers:{providers}"))
            .unwrap()
    ));

    let (code, _, said) = home.said(&["-m", "big", "fix", "it"]).await;

    assert_eq!((code, said.as_str()), (Some(5), ""));

    let hello: Value =
        serde_json::from_str(&std::fs::read_to_string(home.path().join("hello.json")).unwrap())
            .unwrap();

    assert_eq!(hello["method"], "initialize");
    assert_eq!(hello["params"]["objective"], "fix it");
    assert_eq!(hello["params"]["model"], "big");
    assert_eq!(hello["params"]["config"], json!({"theme": "plain"}));

    // The front end is told which rumbo started it, to start others.
    assert_eq!(
        std::fs::read_to_string(home.path().join("self"))
            .unwrap()
            .trim(),
        env!("CARGO_BIN_EXE_rumbo")
    );

    // One that does not open the connection is an error of rumbo's.
    let home = Home::new(
        "system:\n  default_provider: local\n  frontend: deaf\n\
         providers:\n  local:\n    command: [x]\n\
         frontends:\n  deaf:\n    command: [sh, -c, exit 3]\n",
    );

    let (code, _, said) = home.said(&[]).await;

    assert_eq!(
        (code, said.as_str()),
        (
            Some(1),
            "rumbo: the front end closed the connection before it answered initialize\n"
        )
    );
}

// Windows has no ps to ask.
#[cfg(unix)]
#[tokio::test]
async fn rumbo_says_what_its_processes_use() {
    let home = Home::new(&with_canned("HOME"));

    replies(home.path(), "canned", &["Hello."]);

    let mut front = FrontEnd::start(&home, &["serve"]).await;

    // The provider is started by the first thing that needs it.
    front.ask(1, "describe", json!({})).await;

    let (answer, _) = front.ask(2, "processes", json!({})).await;
    let processes = answer["result"]["processes"].as_array().unwrap();
    let (host, provider) = (&processes[0], &processes[1]);

    assert_eq!(host["role"], "host");
    assert!(host["memory"].as_u64().unwrap() > 0);
    assert_eq!(provider["role"], "provider");
    assert_eq!(provider["name"], "canned");
    assert_eq!(provider["parent"], host["pid"]);

    let (shown, _) = front
        .ask(3, "invoke", json!({"target": "host", "name": "processes"}))
        .await;

    let shown = shown["result"]["text"].as_str().unwrap();

    assert!(
        shown.contains("\n") && shown.contains("  provider canned"),
        "{shown}"
    );
    assert_eq!(front.close().await, Some(0));
}

#[tokio::test]
async fn the_stored_sessions_are_listed_renamed_and_deleted() {
    let home = Home::new(&with_canned("HOME"));

    replies(home.path(), "canned", &["Hello."]);

    assert_eq!(home.said(&["sessions"]).await.1, "no sessions yet\n");
    assert_eq!(home.said(&["sessions", "-json"]).await.1, "[]\n");

    let mut front = FrontEnd::start(&home, &["serve"]).await;
    let (answer, _) = front.ask(1, "run", json!({"objective": "say hi"})).await;
    let id = answer["result"]["session"].as_str().unwrap().to_string();

    // The session a front end works in is in use.
    let listed = home.said(&["sessions", "-json"]).await.1;
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let used = listed[0]["used"].as_str().unwrap();

    assert!(used.ends_with('Z'), "{used}");
    assert_eq!(
        listed,
        json!([{
            "session": id,
            "title": "say hi",
            "dir": home.work().display().to_string(),
            "used": used,
            "state": "done",
            "in_use": true,
            "turns": 1
        }])
    );

    let (code, _, error) = home.said(&["sessions", "rm", &id]).await;

    assert_eq!(code, Some(1));
    assert_eq!(
        error,
        format!("rumbo: session {id} is in use by another rumbo process\n")
    );
    assert_eq!(front.close().await, Some(0));

    assert_eq!(
        home.said(&["sessions", "rename", &id, "a", " better one"])
            .await
            .1,
        format!("session {id} is now \"a better one\"\n")
    );

    let shown = home.said(&["sessions", "-all"]).await.1;
    let lines: Vec<&str> = shown.lines().collect();

    assert!(lines[0].starts_with("SESSION   LAST USED"), "{shown}");
    assert!(lines[1].starts_with(&id), "{shown}");
    assert!(lines[1].ends_with("a better one"), "{shown}");

    assert_eq!(
        home.said(&["sessions", "prune", "-yes", "1h"]).await.1,
        "no session was last used more than 1h ago\n"
    );
    assert_eq!(
        home.said(&["sessions", "rm", &id]).await.1,
        format!("deleted session {id}\n")
    );
    assert_eq!(home.said(&["sessions"]).await.1, "no sessions yet\n");
}

#[tokio::test]
async fn rumbo_comes_with_a_front_end_for_pipes_and_scripts() {
    let home = Home::new(&with_canned("HOME"));

    // Each rumbo starts the provider anew, which answers the same.
    replies(home.path(), "canned", &["Hello."]);

    // With no front end chosen it is plain: the answer is all that goes
    // to stdout, and what happened meanwhile goes to stderr.
    let (code, out, status) = home.said(&["say", "hi"]).await;

    assert_eq!(code, Some(0), "{status}");
    assert_eq!(out, "Hello.\n");

    let id = status
        .strip_prefix("context: environment\nsession: ")
        .and_then(|rest| rest.split_once('\n'))
        .map(|(id, _)| id.to_string())
        .expect(&status);

    assert_eq!(
        status,
        format!(
            "context: environment\nsession: {id}\ntokens: 7 in, 0 cached, 1 out\ncontext 8 tokens\n"
        )
    );

    // What is piped in is the objective, here of the session's next run.
    let mut piped = home
        .rumbo(&["-f", "plain", "-s", &id])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdin = piped.stdin.take().unwrap();

    stdin.write_all(b"and again\n").await.unwrap();
    drop(stdin);

    let ended = soon(piped.wait_with_output()).await.unwrap();

    assert_eq!(ended.status.code(), Some(0));
    assert_eq!(String::from_utf8(ended.stdout).unwrap(), "Hello.\n");

    let asked = home.requests("canned");
    let last = asked.last().unwrap();

    assert_eq!(last["params"]["messages"].as_array().unwrap().len(), 3);
    assert_eq!(
        last["params"]["messages"][2]["content"][0]["text"],
        "and again"
    );

    // With nothing asked and nobody to ask, there is nothing to do.
    let (code, out, status) = home.said(&[]).await;

    assert_eq!(
        (code, out.as_str(), status.as_str()),
        (Some(1), "", "rumbo: no objective given\n")
    );

    // It has no configuration, so one chosen for it is refused.
    let home = Home::new(&format!(
        "{}frontends:\n  plain:\n    config:\n      theme: dark\n",
        with_canned("HOME")
    ));

    let (code, _, status) = home.said(&["go"]).await;

    assert_eq!(
        (code, status.as_str()),
        (
            Some(1),
            "rumbo: plain has no configuration, and was given theme; take it out of \
             frontends.plain.config\n"
        )
    );
}
