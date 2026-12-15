//! What the processes of the harness use of the machine: the harness, the
//! programs it started, and theirs. `ps` says it, the same on Linux and on
//! macOS, and nothing else of the system is read. Windows has no `ps`, so
//! there the harness says that it cannot.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use rumbo_frontend::{ProcessRole, ProcessUse};
use tokio::process::Command;

/// How long `ps` has to answer.
const PATIENCE: Duration = Duration::from_secs(5);

/// The command comes last, since a name can have spaces in it. Its
/// arguments are left out: they can hold what nobody should be shown.
const ASKED: [&str; 3] = ["-A", "-o", "pid=,ppid=,pgid=,rss=,time=,comm="];

/// A process of the machine, as `ps` tells it.
#[derive(Debug, Clone, PartialEq)]
struct Running {
    pid: u32,
    parent: u32,
    group: u32,
    /// In bytes.
    memory: u64,
    /// In seconds.
    cpu: f64,
    command: String,
}

/// What a process the harness started is to it: its role, and for a
/// provider, which one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Started {
    pub role: ProcessRole,
    pub name: Option<String>,
}

impl Started {
    pub fn of(role: ProcessRole) -> Self {
        Self { role, name: None }
    }
}

/// The processes of the harness as they are now, where `started` are those
/// it knows by their ids.
pub(crate) async fn now(started: &HashMap<u32, Started>) -> Result<Vec<ProcessUse>, String> {
    if cfg!(windows) {
        return Err("rumbo cannot say what its processes use on Windows yet".to_string());
    }

    let failed = |why: String| format!("ps did not say what the processes use: {why}");

    let asking = Command::new("ps")
        .args(ASKED)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| failed(error.to_string()))?;

    // It lists itself, which is gone by the time anyone reads the answer.
    let itself = asking.id();

    let output = tokio::time::timeout(PATIENCE, asking.wait_with_output())
        .await
        .map_err(|_| failed("it took too long".to_string()))?
        .map_err(|error| failed(error.to_string()))?;

    if !output.status.success() {
        return Err(failed(output.status.to_string()));
    }

    let mut all = parse(&String::from_utf8_lossy(&output.stdout));

    all.retain(|each| Some(each.pid) != itself);

    Ok(under(&all, std::process::id(), started))
}

/// Reads what `ps` printed, a process to a line. A line that cannot be
/// read, such as one of a process that ended while `ps` looked, is left out.
fn parse(output: &str) -> Vec<Running> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();

            let running = Running {
                pid: fields.next()?.parse().ok()?,
                parent: fields.next()?.parse().ok()?,
                group: fields.next()?.parse().ok()?,
                memory: fields.next()?.parse::<u64>().ok()? * 1024,
                cpu: seconds(fields.next()?)?,
                command: String::new(),
            };

            let command = fields.collect::<Vec<_>>().join(" ");
            let name = Path::new(&command).file_name()?.to_string_lossy();

            Some(Running {
                command: name.into_owned(),
                ..running
            })
        })
        .collect()
}

/// Reads a processor time as `ps` writes it: `[days-]hours:minutes:seconds`
/// on Linux, and `minutes:seconds.hundredths` on macOS.
fn seconds(text: &str) -> Option<f64> {
    let (days, text) = match text.split_once('-') {
        Some((days, rest)) => (days.parse::<u32>().ok()?, rest),
        None => (0, text),
    };

    let total = text.split(':').try_fold(0.0, |total, part| {
        let value = part.parse::<f64>().ok().filter(|value| *value >= 0.0)?;

        Some(total * 60.0 + value)
    })?;

    Some(total + f64::from(days) * 24.0 * 60.0 * 60.0)
}

/// The processes of the harness `host` among `all`: the harness first, and
/// then those under it, each after the one that started it. What one of
/// `started` started is its too, so the server a provider runs is that
/// provider's, and anything else the harness started is a command. One that
/// left the process that started it still counts while it is in the group of
/// one of `started`.
fn under(all: &[Running], host: u32, started: &HashMap<u32, Started>) -> Vec<ProcessUse> {
    let Some(own) = all.iter().find(|each| each.pid == host) else {
        return Vec::new();
    };

    let mut children: BTreeMap<u32, Vec<&Running>> = BTreeMap::new();
    let mut sorted: Vec<&Running> = all.iter().collect();

    sorted.sort_by_key(|each| each.pid);

    for each in &sorted {
        children.entry(each.parent).or_default().push(each);
    }

    let left = sorted.iter().filter_map(|each| {
        let known = started.get(&each.group)?;

        Some((*each, known.clone()))
    });

    // What is left to list, the next one last.
    let mut waiting: Vec<(&Running, Started)> = left.collect();

    waiting.reverse();
    waiting.push((own, Started::of(ProcessRole::Host)));

    let mut listed = Vec::new();
    let mut seen = HashSet::new();

    while let Some((process, inherited)) = waiting.pop() {
        if !seen.insert(process.pid) {
            continue;
        }

        let what = started.get(&process.pid).cloned().unwrap_or(inherited);

        // What the harness starts is a command until it says otherwise.
        let theirs = if process.pid == host {
            Started::of(ProcessRole::Command)
        } else {
            what.clone()
        };

        let next = children.get(&process.pid).into_iter().flatten().rev();

        waiting.extend(next.map(|child| (*child, theirs.clone())));

        listed.push(ProcessUse {
            pid: process.pid,
            parent: process.parent,
            role: what.role,
            name: what.name,
            command: process.command.clone(),
            memory: process.memory,
            cpu: process.cpu,
        });
    }

    listed
}

/// The processes as a person reads them: a line for each, under the one
/// that started it, and what they use together.
pub(crate) fn written(processes: &[ProcessUse]) -> String {
    let header = ["PID", "WHAT", "PROGRAM", "MEMORY", "CPU"].map(str::to_string);
    let mut rows = vec![header];

    // How far under the harness each process is. One that left the process
    // that started it is shown under the harness.
    let mut depths: HashMap<u32, usize> = HashMap::new();

    for (index, process) in processes.iter().enumerate() {
        let depth = match depths.get(&process.parent) {
            _ if index == 0 => 0,
            Some(depth) => depth + 1,
            None => 1,
        };

        depths.insert(process.pid, depth);

        let what = match &process.name {
            Some(name) => format!("{} {name}", process.role),
            None => process.role.to_string(),
        };

        rows.push([
            process.pid.to_string(),
            format!("{}{what}", "  ".repeat(depth)),
            process.command.clone(),
            memory(process.memory),
            time(process.cpu),
        ]);
    }

    let widths: [usize; 5] = std::array::from_fn(|column| {
        rows.iter()
            .map(|row| row[column].chars().count())
            .max()
            .unwrap_or_default()
    });

    let mut lines: Vec<String> = rows
        .iter()
        .map(|row| {
            let cells: Vec<String> = row
                .iter()
                .zip(widths)
                .map(|(cell, width)| format!("{cell:width$}"))
                .collect();

            cells.join("  ").trim_end().to_string()
        })
        .collect();

    let count = match processes.len() {
        1 => "1 process".to_string(),
        count => format!("{count} processes"),
    };

    // Memory two processes share is counted in each, so the sum is the most
    // they can hold together.
    lines.push(format!(
        "{count}, at most {} of memory, {} of processor time",
        memory(processes.iter().map(|process| process.memory).sum()),
        time(processes.iter().map(|process| process.cpu).sum())
    ));

    lines.join("\n")
}

fn memory(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

fn time(seconds: f64) -> String {
    let whole = seconds as u64;

    if whole >= 60 {
        return format!("{}m{:02}s", whole / 60, whole % 60);
    }

    // To the hundredth, which is as fine as any `ps` writes it.
    format!("{}s", (seconds * 100.0).round() / 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRINTED: &str = "
    1     0     1  12000 00:00:09 /sbin/init
 4100     1  4100   9000 00:00:01 zsh
 4120  4100  4120  24512 00:00:00 rumbo
 4131  4120  4131  18848 1-00:00:02 /opt/rumbo claude
 4152  4131  4131  60416 0:01.25 node
 4190     1  4180  11264 00:01:10 python3
 4203  4120  4120   3000 00:00:00 sh
 gone
";

    #[test]
    fn the_processes_of_a_harness_are_those_it_started_and_theirs() {
        let all = parse(PRINTED);

        assert_eq!(all.len(), 7);

        let started = HashMap::from([
            (
                4131,
                Started {
                    role: ProcessRole::Provider,
                    name: Some("claude".to_string()),
                },
            ),
            // The process that led the group is gone, and left another.
            (4180, Started::of(ProcessRole::Background)),
        ]);

        let listed = under(&all, 4120, &started);

        assert_eq!(
            written(&listed[..3]),
            "PID   WHAT                 PROGRAM       MEMORY   CPU\n\
             4120  host                 rumbo         23.9 MB  0s\n\
             4131    provider claude    rumbo claude  18.4 MB  1440m02s\n\
             4152      provider claude  node          59.0 MB  1.25s\n\
             3 processes, at most 101.3 MB of memory, 1440m03s of processor time"
        );

        let told: Vec<(u32, String, Option<&str>)> = listed
            .iter()
            .map(|each| (each.pid, each.role.to_string(), each.name.as_deref()))
            .collect();

        assert_eq!(
            told,
            [
                (4120, "host".to_string(), None),
                (4131, "provider".to_string(), Some("claude")),
                (4152, "provider".to_string(), Some("claude")),
                (4203, "command".to_string(), None),
                (4190, "background".to_string(), None),
            ]
        );

        assert_eq!(listed[1].cpu, 86_402.0);
        assert_eq!(listed[2].cpu, 1.25);
        assert_eq!(listed[2].memory, 60_416 * 1024);

        assert!(under(&all, 9, &started).is_empty());
    }
}
