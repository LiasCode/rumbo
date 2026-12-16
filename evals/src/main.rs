//! Runs the same tasks against any rumbo binary that speaks the session format.
mod options;
mod task;

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use rumbo_session::{Record, Store};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::time::timeout;

use options::Options;
use task::Project;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Default, Serialize)]
struct Outcome {
    task: String,
    model: String,
    run: usize,
    passed: bool,
    exit_code: i32,
    seconds: f64,
    turns: usize,
    tool_calls: usize,
    compactions: usize,
    input_tokens: u64,
    cached_tokens: u64,
    output_tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    workdir: Option<PathBuf>,
}

impl Outcome {
    fn measure(&mut self, store: Store) -> Result<()> {
        for session in store.sessions(None)? {
            for entry in store.entries(&session.id)? {
                let usage = match entry.record {
                    Record::Assistant(answer) => {
                        self.turns += 1;
                        self.tool_calls += answer.message.into_message().calls().count();
                        answer.usage
                    }
                    Record::Compaction(summary) => {
                        self.compactions += 1;
                        summary.usage
                    }
                    _ => continue,
                };

                self.input_tokens += usage.input + usage.cache_write;
                self.cached_tokens += usage.cache_read;
                self.output_tokens += usage.output;
            }
        }

        Ok(())
    }
}

// Only the selected provider travels to a fresh project. The agent still
// resolves credentials in its own home, not in the temporary data directory.
fn configuration(provider: &str) -> Result<Value> {
    let home = rumbo_cli::home::Home::find()?;
    let config = rumbo_cli::config::Config::read(&home.config)
        .map_err(|_| "cannot read the provider configuration")?;
    let selected = config.providers.get(provider);

    Ok(match selected {
        Some(value) => json!({"providers":{(provider):value}}),
        None => json!({}),
    })
}

async fn evaluate(task: &Path, run: usize, opts: &Options, config: &Value) -> Result<Outcome> {
    let project = Project::prepare(task)?;
    let work = project.work.path();
    let data = work.join("data");
    let path = work.join("config.yaml");
    let (provider, model) = opts.provider()?;
    fs::write(&path, serde_json::to_vec(config)?)?;

    let command = || {
        let mut cmd = Command::new(&opts.binary);
        cmd.current_dir(&project.repo)
            .env("RUMBO_CONFIG", &path)
            .env("RUMBO_DATA", &data)
            .env("RUMBO_AMBIENT_DIR", work.join("ambient"))
            .stdin(Stdio::null());
        cmd
    };
    for setting in &opts.settings {
        let status = command()
            .args(["system", "set", setting])
            .stdout(Stdio::null())
            .status()
            .await?;
        if !status.success() {
            return Err("rumbo rejected a setting".into());
        }
    }

    let mut agent = command();
    agent
        .args([
            "-f",
            "plain",
            "-p",
            provider,
            "-m",
            model,
            "--",
            project.objective()?.trim(),
        ])
        .stdout(File::create(work.join("output.txt"))?)
        .stderr(File::create(work.join("progress.txt"))?)
        .kill_on_drop(true);
    rumbo_procgroup::own(agent.as_std_mut());

    let start = Instant::now();
    let mut child = agent.spawn()?;
    let pid = child.id().ok_or("no agent process")?;
    let exit_code = match timeout(opts.timeout, child.wait()).await {
        Ok(status) => status?.code().unwrap_or(1),
        Err(_) => {
            #[cfg(unix)]
            {
                use nix::sys::signal::{Signal, killpg};
                use nix::unistd::Pid;
                let _ = killpg(Pid::from_raw(pid.try_into()?), Signal::SIGINT);
            }
            #[cfg(not(unix))]
            rumbo_procgroup::kill(pid);

            if timeout(Duration::from_secs(30), child.wait())
                .await
                .is_err()
            {
                rumbo_procgroup::kill(pid);
                child.wait().await?;
            }
            130
        }
    };
    let mut result = Outcome {
        task: task.file_name().unwrap().to_string_lossy().into_owned(),
        model: opts.model.clone(),
        run,
        exit_code,
        seconds: start.elapsed().as_secs_f64(),
        ..Outcome::default()
    };
    result.measure(Store::new(data))?;
    result.passed = project.script("check.sh")? && exit_code == 0;
    if opts.keep || !result.passed {
        result.workdir = Some(project.work.keep());
    }

    Ok(result)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let opts = Options::parse()?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tasks");
    let mut tasks = Vec::new();
    for item in fs::read_dir(root)? {
        let item = item?;
        if item.file_type()?.is_dir() && item.file_name().to_string_lossy().contains(&opts.filter) {
            tasks.push(item.path());
        }
    }
    tasks.sort();
    if tasks.is_empty() {
        return Err("no matching task".into());
    }

    if opts.selftest {
        for task in tasks {
            let project = Project::prepare(&task)?;
            if project.script("check.sh")?
                || !project.script("solution.sh")?
                || !project.script("check.sh")?
            {
                return Err(format!(
                    "broken task {}: see {}",
                    task.display(),
                    project.work.keep().display()
                )
                .into());
            }
            println!("{} ok", task.file_name().unwrap().to_string_lossy());
        }
        return Ok(());
    }

    let config = configuration(opts.provider()?.0)?;
    let mut passed = 0;
    for task in &tasks {
        for run in 1..=opts.runs {
            let result = evaluate(task, run, &opts, &config).await?;
            passed += usize::from(result.passed);
            let line = serde_json::to_string(&result)?;
            println!("{line}");
            if let Some(path) = &opts.out {
                writeln!(
                    OpenOptions::new().create(true).append(true).open(path)?,
                    "{line}"
                )?;
            }
        }
    }
    eprintln!("{passed}/{} passed", tasks.len() * opts.runs);
    Ok(())
}
