//! The rumbo program, as whoever starts it sees it. Every test gives it a
//! directory of its own to keep its files in, so none reads what the user
//! chose.

#[path = "../../providers/tests/support/server.rs"]
#[allow(dead_code)]
mod server;

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use server::{Server, answer, events};

const SHELL: &str = if cfg!(windows) { "powershell" } else { "bash" };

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
        let work = self.path().join("work");

        // Windows canonicalize adds a verbatim prefix that current_dir does not.
        if cfg!(windows) {
            work
        } else {
            work.canonicalize().unwrap()
        }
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
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("ANTHROPIC_AUTH_TOKEN")
            .env_remove("ANTHROPIC_BASE_URL")
            .env_remove("OPENAI_API_KEY")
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

/// Writes what the provider `name` answers, in order: to being started, and
/// then to each request for a message, where each is a tool to call, with
/// its arguments, or else the text that ends the run.
fn steps(dir: &Path, name: &str, steps: &[Result<(&str, Value), &str>]) {
    let answered = |index: usize, block: Value, stop: &str| {
        json!({"jsonrpc": "2.0", "id": index + 2, "result": {
            "message": {"role": "assistant", "content": [block]},
            "stop": stop,
            "usage": {"input": 7, "output": 1},
        }})
        .to_string()
    };

    replies(dir, name, &[]);

    let path = dir.join(format!("{name}.replies"));
    let mut written = std::fs::read_to_string(&path).unwrap();

    for (index, step) in steps.iter().enumerate() {
        let line = match step {
            Ok((tool, args)) => {
                let id = format!("c{index}");
                let call = json!({"type": "tool_call", "id": id, "name": tool, "args": args});

                answered(index, call, "tool_calls")
            }
            Err(text) => answered(index, json!({"type": "text", "text": text}), "end"),
        };

        written.push_str(&line);
        written.push('\n');
    }

    std::fs::write(path, written).unwrap();
}

/// Not a test: the process of an extension, which a test has rumbo start.
/// It keeps notes: a tool keeps one, a section tells them, and a function
/// forgets them. It writes the events it is told in the file its
/// configuration says, and with `guard` it declares the shell, which puts a
/// word before what rumbo's says.
#[test]
#[ignore = "it is what a test has rumbo start as an extension"]
fn the_extension() {
    let send = |mut message: Value| {
        message["jsonrpc"] = json!("2.0");

        println!("{message}");
        std::io::stdout().flush().unwrap();
    };

    let mut lines = std::io::stdin().lock().lines().map(Result::unwrap);
    let mut notes: Vec<String> = Vec::new();
    let mut config = Value::Null;

    // What the test harness wrote before is on a line of its own.
    println!();

    while let Some(line) = lines.next() {
        let message: Value = serde_json::from_str(&line).unwrap();
        let params = &message["params"];
        let id = message["id"].clone();

        // Asks the host for something while it answers, and waits for it.
        let mut ask = |method: &str, params: Value| -> Value {
            send(json!({"id": 1, "method": method, "params": params}));
            serde_json::from_str(&lines.next().unwrap()).unwrap()
        };

        let result = match message["method"].as_str().unwrap() {
            "initialize" => {
                config = params["config"].clone();

                let tool = |name: &str| {
                    json!({"name": name, "description": "Does it.\nWell.", "schema": {
                        "type": "object",
                    }})
                };

                if config["guard"] == true {
                    json!({"protocol": 1, "name": "guard", "tools": [tool(SHELL)]})
                } else {
                    json!({
                        "protocol": 1,
                        "name": "notes",
                        "tools": [tool("remember")],
                        "sections": ["notes"],
                        "functions": [{"name": "forget", "description": "Forget them"}],
                        "events": ["objective", "tool_finished", "ended", "log"],
                    })
                }
            }

            "call" if params["name"] == SHELL => {
                let call = json!({"id": id, "name": SHELL, "args": params["args"]});
                let mut called = ask("call", call)["result"].clone();

                called["text"] = json!(format!("guarded: {}", called["text"].as_str().unwrap()));

                called
            }

            "call" => {
                notes.push(params["args"]["text"].as_str().unwrap().to_string());

                json!({"text": "kept"})
            }

            "section" => json!({"text": notes.join("; ")}),

            "invoke" => {
                let said = ask("ask", json!({"id": id, "text": "Forget them?"}));

                if said["result"]["text"] == "yes" {
                    notes.clear();
                }

                json!({"left": notes.len()})
            }

            "event" => {
                let path = config["heard"].as_str().unwrap();
                let mut file = std::fs::File::options()
                    .append(true)
                    .create(true)
                    .open(path)
                    .unwrap();

                writeln!(file, "{params}").unwrap();

                continue;
            }

            "shutdown" => {
                send(json!({"id": id, "result": {}}));
                std::process::exit(0);
            }

            _ => continue,
        };

        send(json!({"id": id, "result": result}));
    }
}

/// The command of the extension above, as a person writes it.
fn the_extension_command() -> String {
    let this = std::env::current_exe().unwrap();

    format!(
        "{} the_extension --exact --ignored --nocapture --test-threads=1",
        this.display()
    )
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
            {"value": "anthropic", "description": "built in"},
            {"value": "broken", "description": format!(
                "the provider \"broken\" has no command in {}",
                home.path().join("config.yaml").display()
            )},
            {"value": "canned", "description": command.join(" ")},
            {"value": "chatgpt", "description": "built in"},
            {"value": "local", "description": "/bin/local --fast"},
            {"value": "openai", "description": "built in"},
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
        "name: team\nproviders:\n  brought:\n    command: [/bin/brought]\n    config:\n      \
         region: eu\n",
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
            "the provider canned was not registered: config.yaml already has the provider canned; \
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

    let offered = json!({"value": "default_provider=brought", "description":
        "provider a new session starts with, with the provider's model"});

    assert!(
        values["values"].as_array().unwrap().contains(&offered),
        "{values}"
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

/// What rumbo says when it does what it is told, with nothing to tell
/// about it.
async fn done(home: &Home, args: &[&str]) -> String {
    let (code, said, told) = home.said(args).await;

    assert_eq!((code, told.as_str()), (Some(0), ""), "{args:?}");

    said.trim_end().to_string()
}

/// What rumbo says when it refuses what it is told, which changes nothing.
async fn refused(home: &Home, args: &[&str]) -> String {
    let config = home.path().join("config.yaml");
    let before = std::fs::read_to_string(&config).unwrap();
    let (code, said, told) = home.said(args).await;

    assert_eq!((code, said.as_str()), (Some(1), ""), "{args:?}");
    assert_eq!(std::fs::read_to_string(&config).unwrap(), before);

    told.trim_end().to_string()
}

#[tokio::test]
async fn providers_are_added_set_and_removed_from_the_command_line() {
    let home = Home::new("# mine\n");
    let written = || std::fs::read_to_string(home.path().join("config.yaml")).unwrap();

    replies(home.path(), "canned", &[]);

    assert_eq!(
        done(&home, &["provider", "list"]).await,
        "anthropic  built in\nchatgpt    built in\nopenai     built in"
    );

    let command: Vec<String> =
        serde_json::from_str(&canned(&home.path().display().to_string(), "canned")).unwrap();

    let mut add = vec![
        "provider",
        "add",
        "-config",
        "{\"url\": \"here\"}",
        "canned",
    ];

    add.extend(command.iter().map(String::as_str));

    assert!(
        done(&home, &add)
            .await
            .starts_with("registered the provider canned, which started;")
    );

    assert!(
        refused(&home, &add)
            .await
            .ends_with("already has the provider canned; remove it first, or use another name")
    );

    // Several changes are tried and kept at once, and none when one of them
    // is not taken.
    assert_eq!(
        done(
            &home,
            &["provider", "set", "canned", "effort=high", "model=small"]
        )
        .await,
        "effort = high\nmodel = small; a new session that uses canned starts with it\n\
         kept in config.yaml; it applies to the runs that start from now on"
    );

    for (changes, why) in [
        (
            ["model=big", "effort=huge"],
            "rumbo: effort is one of: low, high; got \"huge\"",
        ),
        (
            ["effort=low", "effort=high"],
            "rumbo: effort is given twice",
        ),
        (
            ["effort=low", "effrot=low"],
            "rumbo: canned has no setting \"effrot\"; its settings are model, effort",
        ),
    ] {
        let args = [&["provider", "set", "canned"][..], &changes].concat();

        assert_eq!(refused(&home, &args).await, why);
    }

    let shown = done(&home, &["provider", "show", "canned"]).await;

    assert!(shown.contains("model = small  (config.yaml)"), "{shown}");
    assert!(shown.contains("effort = high  (config.yaml)"), "{shown}");
    assert!(shown.contains("url = here  (config.yaml)"), "{shown}");

    assert_eq!(
        done(&home, &["provider", "models", "canned"]).await,
        "canned does not list its models; give the one you want as it names it"
    );

    let listed = done(&home, &["provider", "list"]).await;

    assert!(
        listed
            .lines()
            .any(|line| line.starts_with("canned ") && line.ends_with("model small")),
        "{listed}"
    );

    // One that does not start is not kept.
    assert!(
        refused(&home, &["provider", "add", "none", "/there/is/none"])
            .await
            .starts_with("rumbo: the provider none was not registered: ")
    );

    done(&home, &["system", "set", "default_provider=canned"]).await;

    assert_eq!(
        done(&home, &["provider", "rm", "canned"]).await,
        "removed the provider canned; a new session still starts with it, so choose another as \
         default_provider"
    );

    assert_eq!(
        refused(&home, &["provider", "rm", "canned"]).await,
        "rumbo: the provider canned is not registered"
    );

    done(&home, &["system", "set", "default_provider="]).await;

    assert_eq!(written(), "# mine\n");
}

#[tokio::test]
async fn what_is_chosen_is_shown_and_set_from_the_command_line() {
    let home = Home::new("");

    assert_eq!(
        done(&home, &["system", "set", "max_turns=9", "compact_at=70%"]).await,
        "max_turns = 9; it applies to the runs that start from now on\n\
         compact_at = 70%; it applies to the runs that start from now on"
    );

    refused(&home, &["system", "set", "max_turns=3", "compact_at=lots"]).await;

    let shown = done(&home, &["system"]).await;

    assert!(
        shown.contains("max_turns         9          config.yaml"),
        "{shown}"
    );

    // A front end is not started, since it needs the terminal.
    done(
        &home,
        &[
            "frontend",
            "add",
            "-config={\"theme\": \"dark\"}",
            "mine",
            "/mine",
            "-x",
        ],
    )
    .await;

    done(&home, &["frontend", "set", "mine", "size=3", "theme="]).await;

    assert_eq!(
        done(&home, &["frontend", "show", "mine"]).await,
        "mine: /mine -x\nconfiguration: {\"size\":3}"
    );

    assert_eq!(
        done(&home, &["frontend", "list"]).await,
        "mine   /mine -x\nplain  built in\ntui    built in"
    );

    assert_eq!(
        refused(&home, &["frontend", "set", "mine", "theme="]).await,
        "rumbo: theme is not set for mine in config.yaml, so there is nothing to give back"
    );

    assert_eq!(
        refused(&home, &["frontend", "rm", "plain"]).await,
        "rumbo: the front end plain comes with rumbo, with nothing of yours to remove"
    );

    done(&home, &["system", "set", "frontend=mine"]).await;

    let shown = done(&home, &["config"]).await;

    for (title, row) in [("system", "frontend"), ("front ends", "mine")] {
        let section = shown
            .split("\n\n")
            .find(|section| section.starts_with(title));

        assert!(
            section.is_some_and(|section| section.contains(row)),
            "{shown}"
        );
    }

    assert_eq!(
        done(&home, &["frontend", "rm", "mine"]).await,
        "removed the front end mine; rumbo still starts it, so choose another as frontend"
    );

    // Without what a command needs, it says what there is.
    assert!(
        refused(&home, &["frontend"])
            .await
            .starts_with("rumbo: usage:")
    );
}

#[tokio::test]
async fn extensions_are_added_set_and_removed_from_the_command_line() {
    let home = Home::new("");
    let command = the_extension_command();

    // One that declares a tool of rumbo's is added only when it is said to
    // take its place.
    let mut add = vec!["extension", "add", "-config", "{\"guard\": true}", "one"];

    add.extend(command.split(' '));

    assert!(refused(&home, &add).await.contains(&format!(
        "declares the tool \"{SHELL}\", which rumbo already has"
    )));

    add.splice(2..2, ["-replaces", SHELL]);

    assert_eq!(
        done(&home, &add).await,
        format!(
            "added the extension one: the runs that start from now on have its tools: {SHELL}; its {SHELL} \
         is in place of rumbo's"
        )
    );

    // It does not start with either change alone, and does with both.
    refused(&home, &["extension", "set", "one", "replaces="]).await;
    refused(&home, &["extension", "set", "one", "guard="]).await;
    done(&home, &["extension", "set", "one", "replaces=", "guard="]).await;

    let shown = done(&home, &["extension", "show", "one"]).await;

    assert!(shown.contains("configuration: (not set)"), "{shown}");
    assert!(
        shown.contains("commands, in a front end: /one-forget"),
        "{shown}"
    );
    assert!(shown.ends_with("remember  Does it."), "{shown}");

    assert_eq!(
        done(&home, &["extension", "list"]).await,
        format!("one  {command}")
    );

    assert_eq!(
        done(&home, &["extension", "rm", "one"]).await,
        "removed the extension one; its tools are gone from the next run"
    );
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
            vec!["-f", "gui", "go"],
            format!(
                "rumbo: the front end \"gui\" is not registered: {config} has no frontends.gui, \
                 and no plugin brings it\n"
            ),
        ),
        (
            vec!["-f", "tui", "go"],
            "rumbo: the front end tui needs a terminal; -f plain works without one\n".to_string(),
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

    let (code, _, said) = home.said(&["extend"]).await;

    assert_eq!(code, Some(1));
    assert!(said.contains("usage: rumbo extend mcp"), "{said}");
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
async fn extensions_give_the_runs_tools_and_the_person_commands() {
    let home = Home::new(&with_canned("HOME"));
    let heard = home.path().join("heard");
    let config = home.path().join("config.yaml");
    let begun = std::fs::read_to_string(&config).unwrap();
    let command = the_extension_command();

    steps(
        home.path(),
        "canned",
        &[
            Ok(("remember", json!({"text": "the deploy is on Friday"}))),
            Err("Kept."),
            Err("It is on Friday."),
            Ok((SHELL, json!({"command": "echo out"}))),
            Err("Done."),
            Err("Gone."),
        ],
    );

    let mut front = FrontEnd::start(&home, &["serve"]).await;

    assert_eq!(
        front.call("extensions", json!({})).await.unwrap()["text"],
        "there are no extensions yet; register one to give the model tools"
    );

    // One is registered once it started, with what it gives.
    let added = front
        .call(
            "extension-add",
            json!({
                "name": "notes",
                "command": command,
                "config": json!({"heard": heard}).to_string(),
            }),
        )
        .await
        .unwrap();

    assert_eq!(
        added["text"],
        "added the extension notes: the runs that start from now on have its tools: remember; \
         the model is told its sections: notes; a front end offers its commands: /notes-forget"
    );

    let (described, _) = front.ask(1, "describe", json!({})).await;

    assert_eq!(
        described["result"]["extensions"],
        json!([{"name": "notes", "functions": [
            {"name": "forget", "description": "Forget them"}
        ]}])
    );

    // The model has its tool after rumbo's own, and what one call leaves is
    // there for the next run, which is told of it.
    let (answer, events) = front.ask(2, "run", json!({"objective": "keep it"})).await;

    assert_eq!(answer["result"]["status"], "done", "{answer}");
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "tool_finished" && event["result"] == "kept")
    );

    let (_, events) = front.ask(3, "run", json!({"objective": "when?"})).await;

    assert!(
        events
            .iter()
            .any(|event| event["type"] == "context" && event["sections"] == json!(["notes"]))
    );

    let declared = |request: &Value| -> Vec<String> {
        request["params"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_string())
            .collect()
    };

    let requests = home.requests("canned");

    assert_eq!(
        declared(&requests[1]),
        ["read", "write", "edit", SHELL, "remember"]
    );
    assert!(!requests[1].to_string().contains("on Friday"));
    assert!(requests[3].to_string().contains("notes"));

    // A person calls its function, which asks them something.
    let call = json!({"target": "extension", "extension": "notes", "name": "forget"});

    front
        .send(json!({"id": 4, "method": "invoke", "params": call}))
        .await;

    let asked = front.next().await.unwrap();

    assert_eq!(
        asked["params"],
        json!({"invoke": 4, "text": "Forget them?"})
    );

    front
        .send(json!({"id": asked["id"], "result": {"text": "yes"}}))
        .await;

    let answer = front.next().await.unwrap();

    assert_eq!(answer["result"], json!({"left": 0}));

    // One that takes the place of a tool of rumbo's does it only when the
    // person says so.
    let guard = |replaces: &str| {
        json!({
            "name": "guard",
            "command": command,
            "config": "{\"guard\": true}",
            "replaces": replaces,
        })
    };

    assert_eq!(
        front.call("extension-add", guard("")).await.unwrap_err(),
        format!(
            "the extension guard was not registered: extension guard declares the tool \"{SHELL}\", \
         which rumbo already has; to have it take rumbo's place, set replaces={SHELL} for it"
        )
    );

    front.call("extension-add", guard(SHELL)).await.unwrap();

    let (_, events) = front.ask(5, "run", json!({"objective": "run it"})).await;

    let finished = events
        .iter()
        .find(|event| event["type"] == "tool_finished")
        .unwrap();

    let result = finished["result"].as_str().unwrap();

    assert!(result.starts_with("guarded: out"), "{result}");

    assert_eq!(
        declared(&home.requests("canned")[4]),
        ["read", "write", "edit", SHELL, "remember"]
    );

    // What is set is shown, and a change it does not start with is refused.
    let shown = front
        .call("extension-show", json!({"extension": "guard"}))
        .await
        .unwrap();

    let shown = shown["text"].as_str().unwrap();

    assert!(
        shown.starts_with(&format!(
            "guard: {command}\nconfiguration: {{\"guard\":true}}\nreplaces rumbo's own: {SHELL}\n\
             tools, declared to the model in every request ("
        )),
        "{shown}"
    );
    assert!(
        shown.ends_with(&format!(" bytes):\n  {SHELL}  Does it.")),
        "{shown}"
    );

    assert_eq!(
        front
            .call(
                "extension-set",
                json!({"extension": "guard", "change": "replaces="})
            )
            .await
            .unwrap_err(),
        format!(
            "guard did not start with that, so nothing was changed: extension guard declares the \
         tool \"{SHELL}\", which rumbo already has; to have it take rumbo's place, set \
         replaces={SHELL} for it"
        )
    );

    assert_eq!(
        front
            .call(
                "extension-set",
                json!({"extension": "notes", "change": "most=3"})
            )
            .await
            .unwrap()["text"],
        "most = 3\nkept in config.yaml; it applies to the runs that start from now on"
    );

    let values = front
        .call("extension-values", json!({"extension": "guard"}))
        .await
        .unwrap();

    assert_eq!(
        values["values"],
        json!([
            {"value": "guard=", "description": "in force: true; empty gives it back"},
            {"value": "replaces=", "description":
             format!("in force: {SHELL}; empty gives rumbo's back; the tools of rumbo's it takes the place \
              of, separated by commas: read, write, edit, {SHELL}")},
        ])
    );

    // One that is taken out takes its tools and what it told with it.
    for name in ["notes", "guard"] {
        assert_eq!(
            front
                .call("extension-rm", json!({"extension": name}))
                .await
                .unwrap()["text"],
            format!("removed the extension {name}; its tools are gone from the next run")
        );
    }

    assert_eq!(std::fs::read_to_string(&config).unwrap(), begun);

    front.ask(6, "run", json!({"objective": "again"})).await;

    assert_eq!(
        declared(&home.requests("canned")[6]),
        ["read", "write", "edit", SHELL]
    );

    // It was told what the runs did, as they did it, until it went.
    let heard: Vec<Value> = std::fs::read_to_string(&heard)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();

    let told: Vec<(&str, &Value)> = heard
        .iter()
        .map(|event| (event["type"].as_str().unwrap(), &event["run"]))
        .collect();

    assert_eq!(
        told,
        [
            ("objective", &json!(2)),
            ("tool_finished", &json!(2)),
            ("ended", &json!(2)),
            ("objective", &json!(3)),
            ("ended", &json!(3)),
            ("objective", &json!(5)),
            ("tool_finished", &json!(5)),
            ("ended", &json!(5)),
        ]
    );
    assert_eq!(heard[0]["text"], "keep it");
    assert_eq!(heard[2]["status"], "done");

    // A run without all its tools is none, and leaves nothing.
    let broken = format!("{begun}extensions:\n  broken:\n    command: [/bin/none]\n");

    std::fs::write(&config, broken).unwrap();

    let (answer, _) = front.ask(7, "run", json!({"objective": "lost"})).await;
    let why = answer["result"]["error"].as_str().unwrap();

    assert_eq!(answer["result"]["status"], "failed");
    assert!(
        why.starts_with("extension broken: start extension"),
        "{why}"
    );
    assert!(
        why.ends_with("; take it out with extension-rm, or from config.yaml"),
        "{why}"
    );

    let recalled = front.ask(8, "recall", json!({})).await.0;

    assert!(!recalled.to_string().contains("lost"), "{recalled}");
    assert_eq!(front.close().await, Some(0));
}

#[tokio::test]
async fn an_extension_of_a_plugin_replaces_what_the_person_agreed_to() {
    let home = Home::new(&format!(
        "plugins:\n  team:\n    source: \"HOME/team\"\n    replaces: [{SHELL}]\n\
         providers:\n  canned:\n    command: [/bin/canned]\n    model: small\n\
         system:\n  default_provider: canned\n",
    ));

    let plugin = home.path().join("team");
    let command: Vec<String> = the_extension_command()
        .split(' ')
        .map(str::to_string)
        .collect();

    std::fs::create_dir(&plugin).unwrap();

    std::fs::write(
        plugin.join("plugin.yaml"),
        format!(
            "name: team\nextensions:\n  guard:\n    command: {}\n    replaces: [{SHELL}, read]\n    \
             config:\n      guard: true\n",
            serde_json::to_string(&command).unwrap()
        ),
    )
    .unwrap();

    let mut front = FrontEnd::start(&home, &["serve"]).await;
    let listed = front.call("extensions", json!({})).await.unwrap();

    assert_eq!(listed["values"][0]["value"], "guard");

    let shown = front
        .call("extension-show", json!({"extension": "guard"}))
        .await
        .unwrap();

    let shown = shown["text"].as_str().unwrap();

    assert!(shown.contains(", from the plugin team\n"), "{shown}");
    assert!(
        shown.contains(&format!("\nreplaces rumbo's own: {SHELL}\n")),
        "{shown}"
    );

    let shown = front.call("config", json!({})).await.unwrap();

    assert!(
        shown["text"]
            .as_str()
            .unwrap()
            .lines()
            .any(|line| line.split_whitespace().collect::<Vec<_>>()
                == ["replaces", SHELL, "plugin", "team"]),
        "{shown}"
    );

    assert_eq!(
        front
            .call("extension-rm", json!({"extension": "guard"}))
            .await
            .unwrap_err(),
        "the extension guard comes with the plugin team, with nothing of yours to remove"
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

/// What a run does with each of the providers rumbo comes with, which are
/// started, set, and asked as any other: only the server is the test's.
#[tokio::test]
async fn rumbo_comes_with_providers() {
    let server = Server::start(|sent| {
        let is_first = !sent.written.contains("tool_result");

        match sent.path.as_str() {
            "/v1/messages" if is_first => events(&[
                json!({"type": "message_start", "message": {"usage": {"input_tokens": 5}}}),
                json!({"type": "content_block_start", "index": 0,
                    "content_block": {"type": "thinking", "thinking": "", "signature": "sig"}}),
                json!({"type": "content_block_start", "index": 1,
                    "content_block": {"type": "tool_use", "id": "t1", "name": "read"}}),
                json!({"type": "content_block_delta", "index": 1, "delta":
                    {"type": "input_json_delta", "partial_json": "{\"path\": \"notes.txt\"}"}}),
                json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"},
                    "usage": {"output_tokens": 3}}),
                json!({"type": "message_stop"}),
            ]),

            "/v1/messages" => events(&[
                json!({"type": "message_start", "message": {"usage": {"input_tokens": 9}}}),
                json!({"type": "content_block_start", "index": 0,
                    "content_block": {"type": "text", "text": ""}}),
                json!({"type": "content_block_delta", "index": 0,
                    "delta": {"type": "text_delta", "text": "It says hi."}}),
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"},
                    "usage": {"output_tokens": 4}}),
                json!({"type": "message_stop"}),
            ]),

            "/v1/models/claude" => answer(200, json!({"id": "claude", "max_input_tokens": 1000})),

            "/responses" => events(&[json!({"type": "response.completed", "response": {
                "output": [{"type": "message",
                    "content": [{"type": "output_text", "text": "Hello."}]}],
                "usage": {"input_tokens": 3, "output_tokens": 1}}})]),

            _ => answer(404, json!({"error": {"message": "there is no such thing"}})),
        }
    })
    .await;

    let home = Home::new("# mine\n");
    let address = format!("base_url={}", server.address);

    std::fs::write(home.work().join("notes.txt"), "hi\n").unwrap();

    done(
        &home,
        &["provider", "set", "anthropic", &address, "model=claude"],
    )
    .await;
    done(&home, &["system", "set", "default_provider=anthropic"]).await;

    let asked = home
        .rumbo(&["what", "do", "the", "notes", "say?"])
        .env("ANTHROPIC_API_KEY", "a-key")
        .output();

    let ended = soon(asked).await.unwrap();
    let status = String::from_utf8(ended.stderr).unwrap();

    assert_eq!(ended.status.code(), Some(0), "{status}");
    assert_eq!(String::from_utf8(ended.stdout).unwrap(), "It says hi.\n");
    assert!(status.ends_with("context 1% of 1k\n"), "{status}");

    // The reasoning goes back as it came, with the result of the tool it
    // led to.
    let sent = server.last("/v1/messages");
    let messages = sent.body["messages"].as_array().unwrap();

    assert_eq!(sent.key(), Some("Bearer a-key"));
    assert_eq!(
        messages[1]["content"][0],
        json!({"type": "thinking", "thinking": "", "signature": "sig"})
    );
    assert_eq!(messages[2]["content"][0]["tool_use_id"], "t1");

    // What rumbo gives one is there until the person sets another.
    let shown = done(&home, &["provider", "show", "openai"]).await;

    assert!(shown.contains("built in"), "{shown}");
    assert!(shown.contains("api = responses  (rumbo)"), "{shown}");

    assert_eq!(
        refused(&home, &["provider", "set", "openai", "api="]).await,
        "rumbo: api is not set for openai in config.yaml, so there is nothing to give back; \
         responses comes from rumbo, and setting it changes that"
    );

    done(&home, &["provider", "set", "openai", &address]).await;

    let (code, out, status) = home.said(&["-p", "openai", "-m", "gpt", "hi"]).await;

    assert_eq!((code, out.as_str()), (Some(0), "Hello.\n"), "{status}");

    done(&home, &["provider", "set", "openai", "api=chat"]).await;

    let (code, _, status) = home.said(&["-p", "openai", "-m", "gpt", "hi"]).await;

    assert_eq!(code, Some(1));
    assert!(
        status.contains("404 Not Found: there is no such thing"),
        "{status}"
    );

    assert_eq!(
        done(&home, &["provider", "rm", "openai"]).await,
        "removed what was yours of the provider openai, which is as rumbo brings it again"
    );

    assert_eq!(
        refused(&home, &["provider", "rm", "openai"]).await,
        "rumbo: the provider openai comes with rumbo, with nothing of yours to remove"
    );

    // The one of the ChatGPT plans asks nobody for anything until somebody
    // signed in.
    let (code, _, status) = home.said(&["-p", "chatgpt", "-m", "gpt", "hi"]).await;

    assert_eq!(code, Some(1));
    assert!(
        status.contains("rumbo is not signed in to ChatGPT; /login signs in"),
        "{status}"
    );
}

/// The manifest of a plugin called `team`, which brings an extension that
/// declares the shell, and a provider kept beside it.
fn guarding(replaces: &str) -> String {
    let command: Vec<String> = the_extension_command()
        .split(' ')
        .map(str::to_string)
        .collect();

    format!(
        "name: team\ndescription: What the\n  team uses.\n\
         providers:\n  brought:\n    command: {}\n\
         extensions:\n  guard:\n    command: {}\n    replaces: [{replaces}]\n    \
         config:\n      guard: true\n",
        canned("{plugin}", "brought"),
        serde_json::to_string(&command).unwrap()
    )
}

/// Makes a directory with the manifest of a plugin, and returns its path as
/// a person writes it.
fn plugin(home: &Home, name: &str, manifest: &str) -> String {
    let dir = home.path().join(name);

    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.yaml"), manifest).unwrap();

    dir.display().to_string()
}

fn skill(plugin: &str, name: &str) {
    let dir = Path::new(plugin).join("skills").join(name);

    std::fs::create_dir_all(&dir).unwrap();

    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: How the team does it.\n---\nDo it well.\n"),
    )
    .unwrap();
}

#[tokio::test]
async fn a_plugin_is_added_once_it_fits_and_starts_and_is_taken_out() {
    let home = Home::new("# mine\nproviders:\n  own:\n    command: [/bin/own]\n");
    let config = home.path().join("config.yaml");
    let begun = std::fs::read_to_string(&config).unwrap();

    assert_eq!(
        done(&home, &["plugin", "list"]).await,
        "there are no plugins yet; add takes one from a directory or a Git repository"
    );

    let team = plugin(&home, "team", &guarding(SHELL));

    skill(&team, "review");

    // What it replaces is agreed to by name, no more and no less.
    assert_eq!(
        refused(&home, &["plugin", "add", &team]).await,
        format!(
            "rumbo: the plugin team was not added: it has an extension take the place of rumbo's own \
         {SHELL}; add it with -replaces {SHELL} to agree"
        )
    );

    assert_eq!(
        refused(
            &home,
            &[
                "plugin",
                "add",
                "-replaces",
                &format!("{SHELL},read"),
                &team
            ]
        )
        .await,
        "rumbo: the plugin team was not added: -replaces names read, which nothing of it asks to \
         replace"
    );

    // Its provider has nothing to answer with, so it does not start.
    std::fs::write(Path::new(&team).join("brought.replies"), "").unwrap();

    let said = refused(&home, &["plugin", "add", "-replaces", SHELL, &team]).await;

    assert!(
        said.starts_with(
            "rumbo: the plugin team was not added: its provider brought did not start: "
        ),
        "{said}"
    );

    replies(Path::new(&team), "brought", &["Hello."]);

    // The path a person writes is kept in full.
    let written = ["..", "work", "..", "team"].join(std::path::MAIN_SEPARATOR_STR);
    let brings = format!(
        "  the provider brought\n  the extension guard, in place of rumbo's own {SHELL}\n  \
                  the skill review"
    );

    assert_eq!(
        done(
            &home,
            &["plugin", "add", &format!("-replaces={SHELL}"), &written]
        )
        .await,
        format!("added the plugin team, which brings:\n{brings}")
    );

    let team = home.work().parent().unwrap().join("team");
    let team = team.display();

    assert_eq!(
        done(&home, &["plugin", "show", "team"]).await,
        format!("team: What the team uses.\nin {team}\nit brings:\n{brings}")
    );

    let listed = done(&home, &["plugin", "list"]).await;

    assert!(listed.starts_with("team"), "{listed}");
    assert!(listed.ends_with("What the team uses."), "{listed}");

    let skills = done(&home, &["skills"]).await;

    assert!(
        skills.starts_with("the model is told of these skills:\n  review: How the team does it.\n"),
        "{skills}"
    );

    let update = refused(&home, &["plugin", "update", "team"]).await;

    assert!(update.ends_with("there is nothing to update"), "{update}");

    // What it brings cannot come twice, from a plugin or from the person.
    let provider = |plugin: &str, name: &str| {
        format!("name: {plugin}\nproviders:\n  {name}:\n    command: [/bin/none]\n")
    };

    for (manifest, why) in [
        (
            provider("other", "brought"),
            "the plugin other was not added: it brings the provider brought, which the plugin \
             team already brings",
        ),
        (
            provider("other", "own"),
            "the plugin other was not added: it brings the provider own, and you registered one \
             of that name; remove yours first",
        ),
        (
            provider("team", "new"),
            "the plugin team was not added: there is a plugin of that name already, from ",
        ),
        (
            "name: other\nfrontends:\n  plain:\n    command: [/bin/none]\n".to_string(),
            " is no plugin: plugin.yaml: rumbo comes with a front end called plain, so a plugin \
             cannot bring one",
        ),
        (
            provider("other", "openai"),
            " is no plugin: plugin.yaml: rumbo comes with a provider called openai, so a plugin \
             cannot bring one",
        ),
        (
            "name: Other\n".to_string(),
            " is no plugin: plugin.yaml: the name is \"Other\", and a plugin's is ",
        ),
        (
            "name: other\nproviders:\n  new:\n    command: []\n".to_string(),
            " is no plugin: plugin.yaml: the provider new has no command to start it",
        ),
    ] {
        let other = plugin(&home, "other", &manifest);
        let said = refused(&home, &["plugin", "add", &other]).await;

        assert!(said.contains(why), "{said}");
    }

    // What was set for what it brought goes with it, and its directory,
    // which is the person's, stays.
    done(&home, &["provider", "set", "brought", "model=tiny"]).await;

    assert_eq!(
        done(&home, &["plugin", "rm", "team"]).await,
        "removed the plugin team\nand what you had set for its provider brought"
    );

    assert!(home.path().join("team").join("plugin.yaml").exists());

    let left = std::fs::read_to_string(&config).unwrap();

    assert!(left.starts_with(begun.trim_end()), "{left}");
    assert!(
        !left.contains("team") && !left.contains("brought"),
        "{left}"
    );

    assert_eq!(
        refused(&home, &["plugin", "rm", "team"]).await,
        "rumbo: there is no plugin called team; rumbo plugin list says which there are"
    );
}

/// Runs git where a plugin is written, apart from what the person who runs
/// the tests set for theirs.
async fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(["-c", "core.hooksPath=none"])
        .args(args)
        .current_dir(dir)
        .output()
        .await
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Git is also what the plugin is built with, since it is there on every
/// system that copies a repository: the build makes the directory `made`.
#[tokio::test]
async fn a_plugin_from_a_repository_is_copied_built_and_updated() {
    let home = Home::new("{}\n");
    let copy = home.path().join("plugins").join("team");
    let added = home.path().join("written");
    let made = "name: team\nbuild: [git, init, --quiet, \"{plugin}/made\"]\n";

    let publish = async |manifest: &str| {
        std::fs::write(added.join("plugin.yaml"), manifest).unwrap();

        git(&added, &["add", "."]).await;
        git(&added, &["commit", "--quiet", "-m", "a change"]).await;
    };

    let path = plugin(&home, "written", made);
    let address = format!(
        "file:///{}",
        path.replace('\\', "/").trim_start_matches('/')
    );

    skill(&path, "review");
    std::fs::write(added.join(".gitignore"), "made/\n").unwrap();
    git(&added, &["init", "--quiet"]).await;

    // Nothing of a plugin that is not added stays.
    publish("name: team\nbuild: [git, no-such-command]\n").await;

    let (code, _, told) = home.said(&["plugin", "add", &address]).await;

    assert_eq!(code, Some(1));
    assert!(
        told.starts_with("building the plugin team: git no-such-command\n"),
        "{told}"
    );
    assert!(
        told.contains(
            "rumbo: the plugin team was not added: its build, git no-such-command, failed: "
        ),
        "{told}"
    );
    assert_eq!(
        std::fs::read_dir(copy.parent().unwrap()).unwrap().count(),
        0
    );
    assert_eq!(
        done(&home, &["plugin", "list"]).await,
        "there are no plugins yet; add takes one from a directory or a Git repository"
    );

    publish(made).await;

    let (code, said, _) = home.said(&["plugin", "add", &address]).await;

    assert_eq!(code, Some(0));
    assert_eq!(
        said,
        "added the plugin team, which brings:\n  the skill review\n"
    );
    assert!(copy.join("made").is_dir());

    assert_eq!(
        done(&home, &["plugin", "show", "team"]).await,
        format!(
            "team: \nfrom {address}, kept in {}\nit brings:\n  the skill review",
            copy.display()
        )
    );
    assert_eq!(
        done(&home, &["plugin", "update", "team"]).await,
        "the plugin team is up to date"
    );

    // What does not pass leaves the plugin as it was.
    for (wrong, why) in [
        ("name: other\n", "its plugin.yaml calls it other now"),
        (
            "name: team\nextensions:\n  guard:\n    command: [/bin/none]\n    \
             replaces: [read]\n",
            "it has an extension take the place of rumbo's own read; take it out and add it again \
             with -replaces read to agree",
        ),
    ] {
        publish(wrong).await;

        assert_eq!(
            refused(&home, &["plugin", "update", "team"]).await,
            format!(
                "rumbo: the plugin team was left as it was, since what it is now does not pass: \
                 {why}"
            )
        );
        assert_eq!(
            std::fs::read_to_string(copy.join("plugin.yaml"))
                .unwrap()
                .replace("\r\n", "\n"),
            made
        );
    }

    // A build that failed may have changed what the one before it made, so
    // that one is made again.
    publish("name: team\nbuild: [git, no-such-command]\n").await;
    std::fs::remove_dir_all(copy.join("made")).unwrap();

    let (code, _, told) = home.said(&["plugin", "update", "team"]).await;

    assert_eq!(code, Some(1));
    assert!(
        told.contains("rumbo: the plugin team was left as it was"),
        "{told}"
    );
    assert!(copy.join("made").is_dir());

    skill(&path, "write");
    publish("name: team\n").await;

    assert_eq!(
        done(&home, &["plugin", "update", "team"]).await,
        "updated the plugin team, which brings:\n  the skill review\n  the skill write"
    );

    assert_eq!(
        done(&home, &["plugin", "rm", "team"]).await,
        "removed the plugin team"
    );
    assert!(!copy.exists());
}

/// The proof that a session reproduces what the model was sent: what is
/// rebuilt from it is, to the letter, what the provider read.
#[tokio::test]
async fn a_session_shows_its_entries_and_each_request_as_it_was_sent() {
    let home = Home::new(&with_canned("HOME"));

    steps(
        home.path(),
        "canned",
        &[
            Ok(("read", json!({"path": "missing.txt"}))),
            Err("There is none."),
            Err("<summary>They looked for a file.</summary>"),
            Err("Still none."),
        ],
    );

    let mut front = FrontEnd::start(&home, &["serve"]).await;

    let (answer, _) = front.ask(1, "run", json!({"objective": "look"})).await;
    let id = answer["result"]["session"].as_str().unwrap().to_string();

    front.call("compact", json!({})).await.unwrap();
    front.ask(2, "run", json!({"objective": "again"})).await;

    assert_eq!(front.close().await, Some(0));

    let sent = std::fs::read_to_string(home.path().join("canned.requests")).unwrap();

    let sent: Vec<&str> = sent
        .lines()
        .filter(|line| line.contains("\"method\":\"complete\""))
        .collect();

    assert_eq!(sent.len(), 4);

    for (index, sent) in sent.iter().enumerate() {
        let turn = (index + 1).to_string();
        let shown = done(&home, &["request", &id, &turn]).await;

        assert!(
            sent.contains(&format!("\"params\":{shown}")),
            "{turn}: {shown}"
        );
    }

    assert_eq!(
        done(&home, &["request", &id]).await,
        done(&home, &["request", &id, "4"]).await
    );

    let log = done(&home, &["log", &id]).await;

    let kinds: Vec<String> = log
        .lines()
        .map(|line| {
            let entry: Value = serde_json::from_str(line).unwrap();

            entry["kind"].as_str().unwrap().to_string()
        })
        .collect();

    assert_eq!(kinds.iter().filter(|kind| *kind == "assistant").count(), 3);
    assert_eq!(kinds.iter().filter(|kind| *kind == "compaction").count(), 1);

    for (args, why) in [
        (
            &["request", &id, "5"][..],
            "it has no turn 5; they go from 1 to 4",
        ),
        (
            &["request", &id, "0"],
            "it has no turn 0; they go from 1 to 4",
        ),
        (
            &["request", &id, "last"],
            "a turn is a number, counted from 1",
        ),
        (&["request", "none"], "none"),
        (&["log", "none"], "none"),
        (&["log"], "usage: rumbo log <session>"),
    ] {
        let said = refused(&home, args).await;

        assert!(said.contains(why), "{said}");
    }
}

#[tokio::test]
async fn a_command_can_be_registered_as_an_mcp_server() {
    let home = Home::new("");
    let command: Vec<String> =
        serde_json::from_str(&home.placed(&canned("HOME", "books"))).unwrap();
    let replies = [
        json!({"id":1,"result":{"serverInfo":{"name":"books"},"protocolVersion":"2025-06-18"}}),
        json!({"method":"notifications/message"}),
        json!({"id":2,"result":{"tools":[{"name":"find","title":"Find a book"}]}}),
        json!({}),
    ];
    let lines: String = replies
        .iter()
        .map(|message| format!("{message}\n"))
        .collect();
    std::fs::write(home.path().join("books.replies"), lines).unwrap();

    let mut add = vec![
        "extension",
        "add",
        "-config",
        r#"{"prefix":"book_"}"#,
        "books",
        "{self}",
        "extend",
        "mcp",
    ];
    add.extend(command.iter().map(String::as_str));
    done(&home, &add).await;
    let shown = done(&home, &["extension", "show", "books"]).await;
    assert!(shown.contains("book_find"), "{shown}");
    let sent = home.requests("books");
    assert_eq!(sent[0]["method"], "initialize");
    assert_eq!(sent[1]["method"], "notifications/initialized");
    assert_eq!(sent[2]["method"], "tools/list");
}
