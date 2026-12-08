//! The `git` CLI with argument arrays, a fixed environment and no prompts.

use crate::proc::{self, Finished, Sink};
use anyhow::{Result, bail};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Caller variables that would redirect wheelsdown's Git away from the repository it chose.
const REDIRECTING: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
];

/// The current process environment without the variables that redirect Git.
pub fn scrubbed_environment() -> BTreeMap<String, String> {
    std::env::vars()
        .filter(|(name, _)| !REDIRECTING.contains(&name.as_str()))
        .collect()
}

#[derive(Clone)]
pub struct Git {
    env: BTreeMap<String, String>,
    network_timeout: Duration,
    gh_user: Option<String>,
}

impl Git {
    pub fn new(env: BTreeMap<String, String>, network_timeout: Duration) -> Self {
        Self {
            env,
            network_timeout,
            gh_user: None,
        }
    }

    pub fn with_gh_user(mut self, gh_user: Option<String>) -> Self {
        self.gh_user = gh_user;
        self
    }

    /// Switches the active `gh` CLI account when `gh_user` is configured (`user` or `user@host`).
    fn ensure_gh_user(&self, cwd: &Path) -> Result<Option<Finished>> {
        let Some(spec) = self.gh_user.as_deref() else {
            return Ok(None);
        };
        let mut command = Command::new("gh");
        command
            .env_clear()
            .envs(&self.env)
            .env("GH_PROMPT_DISABLED", "1")
            .args(["auth", "switch"]);
        if let Some((user, host)) = spec.split_once('@') {
            command.args(["--hostname", host, "--user", user]);
        } else {
            command.args(["--user", spec]);
        }
        command.current_dir(cwd);
        let timeout = Some(self.network_timeout);
        let finished = match crate::store::without_run_lock_inheritance(|| {
            proc::run(&mut command, Sink::Capture, timeout)
        }) {
            Ok(finished) => finished,
            Err(error) => {
                return Ok(Some(Finished {
                    status: None,
                    stdout: Vec::new(),
                    stderr: format!("gh auth switch failed for `{spec}`: {error:#}").into_bytes(),
                    timed_out: false,
                    overflow: false,
                }));
            }
        };
        if finished.success() {
            return Ok(None);
        }
        let detail = {
            let err = finished.stderr_text();
            if err.is_empty() {
                finished.stdout_text()
            } else {
                err
            }
        };
        Ok(Some(Finished {
            status: finished.status,
            stdout: Vec::new(),
            stderr: format!("gh auth switch failed for `{spec}`: {detail}").into_bytes(),
            timed_out: finished.timed_out,
            overflow: finished.overflow,
        }))
    }

    fn command(&self, cwd: &Path, args: &[&str]) -> Command {
        let mut command = Command::new("git");
        command
            .env_clear()
            .envs(&self.env)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_MERGE_AUTOEDIT", "no")
            // Background maintenance would inherit the run lock and outlive the worker.
            .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
            .args(args)
            .current_dir(cwd);
        command
    }

    /// Runs Git and returns the raw result, whatever the exit code.
    pub fn raw(&self, cwd: &Path, args: &[&str]) -> Result<Finished> {
        proc::run(&mut self.command(cwd, args), Sink::Capture, None)
    }

    /// Runs a Git command that talks to a remote, bounded by the network timeout. Run it from
    /// the main worktree: Git resolves relative remote paths against the working directory.
    pub fn raw_network(
        &self,
        cwd: &Path,
        args: &[&str],
        extra: &[(&str, &str)],
    ) -> Result<Finished> {
        if let Some(failed) = self.ensure_gh_user(cwd)? {
            return Ok(failed);
        }
        let mut command = self.command(cwd, args);
        command.envs(extra.iter().copied());
        let timeout = Some(self.network_timeout);
        crate::store::without_run_lock_inheritance(|| {
            proc::run(&mut command, Sink::Capture, timeout)
        })
    }

    /// Runs Git and returns trimmed stdout; fails with Git's message on any error.
    pub fn run(&self, cwd: &Path, args: &[&str]) -> Result<String> {
        let finished = self.raw(cwd, args)?;
        checked(args, &finished)?;
        Ok(finished.stdout_text())
    }

    /// Resolves a revision to a full object id, or `None` when it does not exist.
    pub fn resolve(&self, cwd: &Path, revision: &str) -> Result<Option<String>> {
        let spec = format!("{revision}^{{commit}}");
        let finished = self.raw(cwd, &["rev-parse", "--verify", "--quiet", &spec])?;
        if finished.success() {
            return Ok(Some(finished.stdout_text()));
        }
        if finished.code() == Some(1) {
            return Ok(None);
        }
        checked(&["rev-parse"], &finished)?;
        Ok(None)
    }

    pub fn is_ancestor(&self, cwd: &Path, ancestor: &str, descendant: &str) -> Result<bool> {
        let args = ["merge-base", "--is-ancestor", ancestor, descendant];
        let finished = self.raw(cwd, &args)?;
        match finished.code() {
            Some(0) if finished.success() => Ok(true),
            Some(1) => Ok(false),
            _ => {
                checked(&args, &finished)?;
                Ok(false)
            }
        }
    }

    /// Registered worktrees in `git worktree list --porcelain -z` order.
    pub fn worktrees(&self, cwd: &Path) -> Result<Vec<Worktree>> {
        let finished = self.raw(cwd, &["worktree", "list", "--porcelain", "-z"])?;
        checked(&["worktree", "list"], &finished)?;
        Ok(parse_worktrees(&String::from_utf8_lossy(&finished.stdout)))
    }
}

/// Turns a failed Git result into an error carrying Git's own message.
pub fn checked(args: &[&str], finished: &Finished) -> Result<()> {
    if finished.success() {
        return Ok(());
    }
    let name = args.first().copied().unwrap_or("git");
    if finished.overflow {
        bail!("git {name}: output exceeded {} bytes", proc::CAPTURE_LIMIT);
    }
    if finished.timed_out {
        bail!("git {name}: timed out\n{}", finished.stderr_text());
    }
    let mut message = finished.stderr_text();
    if message.is_empty() {
        message = finished.stdout_text();
    }
    bail!("git {name} failed: {message}")
}

#[derive(Debug, Default, Clone)]
pub struct Worktree {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
}

fn parse_worktrees(text: &str) -> Vec<Worktree> {
    let mut list = Vec::new();
    let mut current: Option<Worktree> = None;
    for field in text.split('\0') {
        if field.is_empty() {
            if let Some(done) = current.take() {
                list.push(done);
            }
            continue;
        }
        let entry = current.get_or_insert_with(Worktree::default);
        if let Some(path) = field.strip_prefix("worktree ") {
            entry.path = PathBuf::from(path);
        } else if let Some(head) = field.strip_prefix("HEAD ") {
            entry.head = Some(head.to_string());
        } else if let Some(branch) = field.strip_prefix("branch ") {
            entry.branch = Some(branch.to_string());
        } else if field == "detached" {
            entry.detached = true;
        } else if field == "bare" {
            entry.bare = true;
        }
    }
    if let Some(done) = current {
        list.push(done);
    }
    list
}
