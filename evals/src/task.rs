use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use tempfile::TempDir;

use crate::Result;

pub struct Project<'a> {
    pub work: TempDir,
    pub repo: PathBuf,
    task: &'a Path,
}

impl<'a> Project<'a> {
    pub fn prepare(task: &'a Path) -> Result<Self> {
        let work = tempfile::Builder::new().prefix("rumbo-eval-").tempdir()?;
        let repo = work.path().join("repo");
        let project = Self { work, repo, task };

        let copied = Command::new("cp")
            .arg("-R")
            .arg(task.join("repo"))
            .arg(&project.repo)
            .status()?;
        if !copied.success() {
            return Err("could not copy the task".into());
        }
        if task.join("setup.sh").exists() && !project.script("setup.sh")? {
            return Err("task setup failed".into());
        }

        for args in [
            &["init", "-q"][..],
            &["add", "--all"],
            &[
                "-c",
                "user.name=eval",
                "-c",
                "user.email=eval@example.invalid",
                "commit",
                "-qm",
                "initial",
            ],
            &["tag", "eval-base"],
        ] {
            let status = Command::new("git")
                .args(args)
                .current_dir(&project.repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .status()?;
            if !status.success() {
                return Err(format!("git {} failed", args[0]).into());
            }
        }

        File::create(project.work.path().join("output.txt"))?;
        Ok(project)
    }

    pub fn script(&self, name: &str) -> Result<bool> {
        let work = self.work.path();
        let log = File::create(work.join(format!("{name}.log")))?;
        let status = Command::new("bash")
            .arg(self.task.join(name))
            .current_dir(&self.repo)
            .env("RUMBO_EVAL_TASK", self.task)
            .env("RUMBO_EVAL_OUTPUT", work.join("output.txt"))
            .env("TMPDIR", work)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .status()?;

        Ok(status.success())
    }

    pub fn objective(&self) -> Result<String> {
        Ok(fs::read_to_string(self.task.join("objective.txt"))?)
    }
}
